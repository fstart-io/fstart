//! Intel-owned bootstrap memory and retained-directory handoff policy.
//!
//! Current boards use development-integrity: no claim is made that flash write
//! protection or persistent rollback enforcement has been established. The
//! software chain still authenticates each executable before entry.

use crate::layout::IntelBootLayout;
use fstart_core::layout::RegionKind;
use fstart_core::services::ServiceError;
use fstart_ffs::root::{BootstrapDescriptor, BootstrapRole};
use fstart_stage::boot::MemoryWindow;

/// Initial stage windows come from the linked descriptor, not authored
/// board bounds. Each contains code plus loader scratch and leaves the
/// next stage disjoint.
pub(crate) fn bootstrap_window(
    descriptor: &BootstrapDescriptor,
    role: BootstrapRole,
    expected_address: u64,
    ram_end: u64,
    geometry: IntelBootLayout<'static>,
) -> Result<MemoryWindow, ServiceError> {
    if descriptor.role != role
        || descriptor.load_addr != expected_address
        || descriptor.entry_offset != 0
    {
        return Err(ServiceError::InvalidParam);
    }
    let kind = match role {
        BootstrapRole::Postcar => RegionKind::BootstrapPostcar,
        BootstrapRole::Mainstage => RegionKind::BootstrapMainstage,
        BootstrapRole::First => return Err(ServiceError::InvalidParam),
    };
    let window = geometry.destination(kind, ram_end)?;
    if window.base != expected_address
        || fstart_stage::boot::bootstrap_footprint(descriptor)
            .map_err(|_| ServiceError::InvalidParam)?
            > window.size
    {
        return Err(ServiceError::InvalidParam);
    }
    Ok(MemoryWindow {
        start: window.base,
        size: window.size,
    })
}

/// The stash remains reserved through mainstage import. Its provenance comes
/// from the predecessor, not from validation of its magic/version fields.
pub(crate) fn handoff(
    geometry: IntelBootLayout<'static>,
) -> Result<&'static fstart_arch::x86::boot::car_teardown::PostcarMtrrStash, ServiceError> {
    use fstart_arch::x86::boot::car_teardown::{POSTCAR_STASH_ADDR, PostcarMtrrStash};
    // SAFETY: Intel's fixed flow reserves this low-DRAM page across CAR teardown.
    let stash = unsafe { &*(POSTCAR_STASH_ADDR as *const PostcarMtrrStash) };
    let bios = geometry.region(RegionKind::Firmware)?;
    if !stash.valid_header()
        || stash.image_base < bios.base
        || Some(stash.image_base + stash.image_size) > bios.end()
    {
        return Err(ServiceError::InvalidParam);
    }
    let locator = fstart_core::ffs::locator::LocatorBlock::parse(&stash.locator)
        .ok_or(ServiceError::InvalidParam)?;
    if locator.image_offset != 0 || !locator.media().validate(stash.image_size) {
        return Err(ServiceError::InvalidParam);
    }
    Ok(stash)
}

/// The FFS this boot runs from: base and size.
pub(crate) fn firmware(geometry: IntelBootLayout<'static>) -> Result<(u64, usize), ServiceError> {
    let stash = handoff(geometry)?;
    Ok((stash.image_base, stash.image_size as usize))
}

/// Whether the `size` bytes at `offset` of the BIOS region are reserved for
/// `name`: by the directory of an FFS that has all of the region, or because the
/// FFS that boots, and with it the slots, starts above them.
#[cfg(feature = "bundle")]
pub(crate) fn reserved_flash<B: crate::IntelBoard>(
    geometry: IntelBootLayout<'static>,
    name: &str,
    offset: u32,
    size: u32,
) -> bool {
    use crate::IntelPlatform;
    if !B::Platform::SLOTS {
        return fstart_stage::ffs::mounted()
            .is_some_and(|ffs| ffs.has_raw_region(name, offset, size, 0xff));
    }
    let end = u64::from(offset) + u64::from(size);
    matches!((geometry.firmware(), firmware(geometry)),
        (Ok((bios, _)), Ok((ffs, _))) if bios + end <= ffs)
}

/// Load a bootstrap stage into `window` through the S3 stage cache
/// ([`fstart_resume::load_stage`]). A resume without a usable cached copy
/// resets to a cold boot: the flash copy may belong to a flash update that
/// happened while suspended.
pub(crate) fn load_stage_with_cache(
    media: &(impl fstart_core::services::BootMedia + ?Sized),
    descriptor: &BootstrapDescriptor,
    window: MemoryWindow,
    reserved: &[MemoryWindow],
    store: &mut fstart_store::Store,
    resume: bool,
    codec: &dyn fstart_stage::boot::Codec,
) -> Result<fstart_stage::boot::VerifiedExecutable, ServiceError> {
    use fstart_resume::stage_cache::CachedStage;
    let stage = match descriptor.role {
        BootstrapRole::Postcar => CachedStage::Postcar,
        BootstrapRole::Mainstage => CachedStage::Mainstage,
        BootstrapRole::First => return Err(ServiceError::InvalidParam),
    };
    let policy = fstart_stage::boot::MemoryPolicy {
        writable: core::slice::from_ref(&window),
        reserved,
        entry_alignment: 1,
    };
    // SAFETY: trained DRAM, bounded family-owned window, and all live stage
    // code/data/stack plus the store excluded by `reserved`. The loader
    // verifies final bytes.
    match unsafe {
        fstart_resume::load_stage(
            media,
            stage,
            descriptor,
            &policy,
            store,
            resume,
            codec,
            &fstart_stage::boot::Measurement::NONE,
        )
    } {
        Ok(verified) => Ok(verified),
        Err(fstart_resume::Error::NotCached) => {
            // The caller owns the reset, including any chipset DRAM-state
            // indication it must clear before re-entering the bootblock.
            fstart_log::error!("stage cache: missing retained stage");
            Err(ServiceError::NotInitialized)
        }
        Err(fstart_resume::Error::Load(error)) => {
            fstart_log::error!("stage cache: {} load failed: {:?}", stage.name(), error);
            Err(ServiceError::HardwareError)
        }
    }
}

#[cfg(feature = "bundle")]
pub(crate) fn mount_intel_ffs(geometry: IntelBootLayout<'static>) -> Result<(), ServiceError> {
    use fstart_core::services::boot_media::MemoryMapped;
    use fstart_ffs::root::DirectoryRef;
    let stash = handoff(geometry)?;
    let (image_base, image_size) = firmware(geometry)?;
    let descriptor =
        BootstrapDescriptor::parse(&stash.descriptor).map_err(|_| ServiceError::InvalidParam)?;
    if descriptor.role != BootstrapRole::Mainstage {
        return Err(ServiceError::InvalidParam);
    }
    let directory =
        DirectoryRef::parse(&stash.directory).map_err(|_| ServiceError::InvalidParam)?;
    directory
        .validate(image_size as u64, 64 * 1024)
        .map_err(|_| ServiceError::InvalidParam)?;
    // SAFETY: the platform supplies the mapped firmware window. The digest was
    // authenticated in bootblock and carried in protected-lifetime handoff RAM.
    let media = unsafe { MemoryMapped::from_raw_addr(image_base, image_size) };
    let locator = fstart_core::ffs::locator::LocatorBlock::parse(&stash.locator)
        .ok_or(ServiceError::InvalidParam)?;
    // SAFETY: same predecessor/lifetime as the directory, bounded by the
    // independently linked firmware window. No keys or policy are transported.
    unsafe { fstart_stage::anchor::install_locator(locator, image_size as u64) }
        .map_err(|_| ServiceError::InvalidParam)?;
    unsafe { fstart_stage::ffs::mount_trusted(media, directory) }
        .map_err(|_| ServiceError::HardwareError)
}

pub(crate) fn running_reservations(
    geometry: IntelBootLayout<'static>,
) -> Result<heapless::Vec<MemoryWindow, 16>, ServiceError> {
    let mut windows = heapless::Vec::new();
    for region in [
        geometry.region(RegionKind::Image)?,
        geometry.region(RegionKind::Writable)?,
    ]
    .into_iter()
    .chain(geometry.exclusions())
    {
        windows
            .push(MemoryWindow {
                start: region.base,
                size: region.size,
            })
            .map_err(|_| ServiceError::InvalidParam)?;
    }
    Ok(windows)
}

/// Size of the warm-reset-preserved CrabEFI deferred variable buffer (128 KiB),
/// placed immediately after the [`RegionKind::FirmwareStore`] window so it is
/// disjoint from postcar, ramstage, the recreated store, and early memtest.
#[cfg(feature = "bundle")]
pub(crate) const DEFERRED_BUFFER_SIZE: u64 = 0x2_0000;

/// Compute the physical DRAM window for CrabEFI's deferred variable journal
/// right after the firmware store window.
#[cfg(feature = "bundle")]
pub(crate) fn deferred_buffer_region(
    geometry: IntelBootLayout<'static>,
) -> Result<fstart_core::layout::Region, ServiceError> {
    let store = geometry.region(RegionKind::FirmwareStore)?;
    let base = store.end().ok_or(ServiceError::InvalidParam)?;
    let end = base
        .checked_add(DEFERRED_BUFFER_SIZE)
        .ok_or(ServiceError::InvalidParam)?;
    if !base.is_multiple_of(0x1000) {
        return Err(ServiceError::InvalidParam);
    }
    for owned in geometry.firmware_owned_regions()? {
        let owned_end = owned.end().ok_or(ServiceError::InvalidParam)?;
        if base < owned_end && end > owned.base {
            return Err(ServiceError::InvalidParam);
        }
    }
    Ok(fstart_core::layout::Region {
        kind: RegionKind::Reserved,
        base,
        size: DEFERRED_BUFFER_SIZE,
    })
}

/// Exclude everything the firmware rewrites across an S3 resume from the map
/// handed to the OS: the bootstrap windows, the boot-media arena, the store
/// window and the low conventional-memory scratch the resume path uses. A
/// normal boot later returns the unused part of the store window.
///
/// When `reserve_deferred` is true, also reserves the 128-KiB deferred
/// variable buffer right after the store window if it lies inside detected RAM,
/// returning `Some(region)` only when that reservation actually succeeded.
///
/// Without this, Linux is free to allocate over the very bytes that postcar
/// and the ramstage are reloaded into on wake.
#[cfg(feature = "bundle")]
pub(crate) fn reserve_firmware_memory(
    e820: &mut fstart_core::services::memory_detect::E820State,
    geometry: IntelBootLayout<'static>,
    reserve_deferred: bool,
) -> Result<Option<fstart_core::layout::Region>, ServiceError> {
    use fstart_core::services::memory_detect::E820Kind;
    for region in geometry.firmware_owned_regions()? {
        e820.reserve_range_as(region.base, region.size, E820Kind::Reserved)?;
    }
    let mut reserved_deferred = None;
    if reserve_deferred {
        let deferred = deferred_buffer_region(geometry)?;
        let end = deferred.end().ok_or(ServiceError::InvalidParam)?;
        let in_ram = e820.entries().iter().any(|entry| {
            entry.kind == E820Kind::Ram as u32
                && entry.addr <= deferred.base
                && entry.addr.saturating_add(entry.size) >= end
        });
        if in_ram {
            e820.reserve_range_as(deferred.base, deferred.size, E820Kind::Reserved)?;
            reserved_deferred = Some(deferred);
        } else {
            fstart_log::warn!(
                "varstore: deferred buffer {:#x}..{:#x} outside detected RAM",
                deferred.base,
                end
            );
        }
    }
    // Postcar handoff stash, S3 wake trampoline and SIPI page.
    e820.reserve_range_as(
        fstart_arch::x86::boot::LOW_SCRATCH_START,
        fstart_arch::x86::boot::LOW_SCRATCH_END - fstart_arch::x86::boot::LOW_SCRATCH_START,
        E820Kind::Reserved,
    )?;
    // Default-SMBASE ASEG: SMM relocation rewrites it during MP init, which
    // runs again on an S3 resume while the suspended OS image is live.
    let (aseg_start, aseg_end) = fstart_arch::x86::mp::SMM_DEFAULT_ASEG;
    e820.reserve_range_as(aseg_start, aseg_end - aseg_start, E820Kind::Reserved)?;
    Ok(reserved_deferred)
}

#[cfg(feature = "bundle")]
pub(crate) fn install_intel_load_policy(
    entries: &[fstart_core::services::memory_detect::E820Entry],
    geometry: IntelBootLayout<'static>,
) -> Result<(), ServiceError> {
    use fstart_core::services::memory_detect::{E820Kind, MAX_E820_ENTRIES};
    use fstart_stage::boot::MemoryPolicy;
    let mut writable = heapless::Vec::<MemoryWindow, MAX_E820_ENTRIES>::new();
    let mut reserved = heapless::Vec::<MemoryWindow, { MAX_E820_ENTRIES + 16 }>::new();
    for entry in entries.iter().filter(|entry| entry.size != 0) {
        let window = MemoryWindow {
            start: entry.addr,
            size: entry.size,
        };
        if entry.kind == E820Kind::Ram as u32 {
            writable
                .push(window)
                .map_err(|_| ServiceError::InvalidParam)?;
        } else {
            reserved
                .push(window)
                .map_err(|_| ServiceError::InvalidParam)?;
        }
    }
    // Never grant generic file loads the IVT/BDA, trampoline, SMRAM, handoff
    // page or the firmware store window.
    for window in running_reservations(geometry)? {
        reserved
            .push(window)
            .map_err(|_| ServiceError::InvalidParam)?;
    }
    // SAFETY: E820 was detected by the chipset and the reserved ranges cover
    // this stage's complete image, heap, stack, scratch and firmware tables.
    // The stage context copies the policy; it never borrows these stack arrays.
    unsafe {
        fstart_stage::directory::set_load_policy(
            &MemoryPolicy {
                writable: &writable,
                reserved: &reserved,
                entry_alignment: 1,
            },
            const { fstart_stage::boot::codec(crate::compression::PAYLOAD) },
        )
    }
    .map_err(|_| ServiceError::InvalidParam)
}
