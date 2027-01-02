//! Intel-owned bootstrap memory and retained-directory handoff policy.
//!
//! The BIOS mapping bounds the selected FFS. Slot updates require a verified
//! hardware lock on RO. Plain boots retain the development trust model.

use crate::layout::IntelBootLayout;
use fstart_arch::x86::boot::car_teardown::PostcarMtrrStash;
use fstart_core::layout::RegionKind;
use fstart_core::services::ServiceError;
use fstart_ffs::root::{BootstrapDescriptor, BootstrapRole};
use fstart_stage::boot::MemoryWindow;

/// Verify slot-local Intel FSP components (`fsp-m`, `fsp-s`) during RO slot
/// admission on FSP platforms so a confirmed slot with damaged FSP falls back.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub(crate) struct IntelFspAssets;

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
impl fstart_stage::slot::ro::SlotAssetCheck for IntelFspAssets {
    fn check<M: fstart_core::services::BootMedia + ?Sized>(
        media: &fstart_stage::root::SliceBootMedia<'_, M>,
        directory: fstart_ffs::root::DirectoryRef,
    ) -> Result<(), fstart_stage::boot::LoadError> {
        fstart_stage::slot::ro::verify_in_place_assets(media, directory, &["fsp-m", "fsp-s"])
    }
}

/// Authenticate the active bootblock FFS `Root` from its mapped flash window.
///
/// # Safety
/// `ffs` must describe a valid, immutable flash window mapped below 4 GiB.
pub(crate) unsafe fn authenticate_bootblock_root(
    ffs: fstart_core::description::Range,
) -> Result<
    (
        fstart_core::services::boot_media::MemoryMapped,
        [u8; fstart_core::ffs::locator::LOCATOR_SIZE],
        fstart_ffs::root::AuthenticatedRoot,
    ),
    ServiceError,
> {
    let size = usize::try_from(ffs.size).map_err(|_| ServiceError::InvalidParam)?;
    // SAFETY: caller guarantees `ffs` is a mapped flash window below 4 GiB.
    let media =
        unsafe { fstart_core::services::boot_media::MemoryMapped::from_raw_addr(ffs.base, size) };
    let locator = unsafe {
        fstart_core::ffs::locator::LocatorRef::read_volatile(fstart_stage::locator_bytes())
    }
    .ok_or(ServiceError::InvalidParam)?
    .value();
    if locator.image_offset != 0 || !locator.media().validate(ffs.size) {
        return Err(ServiceError::InvalidParam);
    }
    let mut locator_bytes = [0; fstart_core::ffs::locator::LOCATOR_SIZE];
    locator.write_to(&mut locator_bytes);
    let root = fstart_stage::root::authenticate_boot_root(&locator_bytes, &media)
        .map_err(|_| ServiceError::HardwareError)?;
    Ok((media, locator_bytes, root))
}

/// The same windows and codecs govern admission at reset and at update time.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub(crate) fn stages<B: crate::IntelBoard>(
    geometry: IntelBootLayout<'static>,
    config: &fstart_core::prolog::PrologConfig,
) -> Option<fstart_ffs::root::SlotContract> {
    use fstart_ffs::root::{SlotContract, StageContract, StageStart};
    let later = |role, kind, compression| {
        let window = geometry.region(kind).ok()?;
        Some(StageContract {
            role,
            load_addr: window.base,
            capacity: window.size,
            start: StageStart::Loaded {
                compression,
                workspace: window.size,
            },
        })
    };
    Some(SlotContract::Chain([
        fstart_stage::slot::prolog::body(
            config,
            BootstrapRole::First,
            fstart_core::prolog::CAR_ALIAS_SIZE,
        ),
        later(
            BootstrapRole::Postcar,
            RegionKind::BootstrapPostcar,
            crate::compression::POSTCAR,
        )?,
        later(
            BootstrapRole::Mainstage,
            RegionKind::BootstrapMainstage,
            B::FACTS.ramstage_compression::<B::Platform>(),
        )?,
    ]))
}

/// Hardware ranges in chip offsets. Only a locked layout can be offered for
/// updates to the payload or the OS.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub(crate) struct Updates {
    pub bios_size: u64,
    pub protection: fstart_core::services::ProtectionLayout,
    pub contract: fstart_ffs::root::SlotContract,
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
impl Updates {
    pub fn from_prolog<B: crate::IntelBoard>(
        geometry: IntelBootLayout<'static>,
        config: &fstart_core::prolog::PrologConfig,
    ) -> Result<Option<Self>, ServiceError> {
        use fstart_stage::slot::{Slot, SlotLayout};
        let invalid = ServiceError::InvalidParam;
        let chip = geometry.region(RegionKind::Flash)?;
        let bios = geometry.region(RegionKind::Firmware)?;
        let chip_size = B::FACTS.flash_size;
        let capacity = config.ro_flash_offset().ok_or(invalid)?;
        let prefix = B::FACTS.mutable_prefix(cfg!(feature = "flash-console"));
        let first = bios.base.checked_sub(chip.base).ok_or(invalid)? + u64::from(prefix);
        if config.rom_tables.get() == 0
            || config.flash_base.get() != chip.base
            || config.flash_size.get() != chip.size
            || chip.size != u64::from(chip_size)
            || u64::from(capacity) < first
            || config.region_base.get() + config.region_size.get() > bios.end().ok_or(invalid)?
        {
            return Err(invalid);
        }
        if config.slot_count.get() == 0 {
            return Ok(None);
        }
        let layout = SlotLayout::from_prolog(config).ok_or(invalid)?;
        layout.validate(capacity).map_err(|_| invalid)?;
        let a = layout.extent(Slot::A).ok_or(invalid)?;
        let last = layout.extent(Slot::B).unwrap_or(a);
        if u64::from(a.offset) < first || (layout.is_ab() && a.end() != Some(last.offset)) {
            return Err(invalid);
        }
        Ok(Some(Self {
            bios_size: bios.size,
            protection: fstart_core::services::ProtectionLayout::new(
                chip_size,
                capacity..chip_size,
                a.offset..last.end().ok_or(invalid)?,
            )?,
            contract: stages::<B>(geometry, config).ok_or(invalid)?,
        }))
    }
}

/// Later stages do not link the prolog, but its record has a fixed address
/// in the identity-mapped reset page.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub(crate) fn prolog() -> Result<fstart_core::prolog::PrologConfig, ServiceError> {
    use fstart_core::prolog::{PROLOG_CONFIG_ADDR, PROLOG_CONFIG_SIZE, PrologConfig};
    // SAFETY: this stage runs under the reset identity map or its DRAM copy.
    let bytes = unsafe { &*(PROLOG_CONFIG_ADDR as *const [u8; PROLOG_CONFIG_SIZE]) };
    unsafe { PrologConfig::read_volatile(bytes) }.ok_or(ServiceError::InvalidParam)
}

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
        BootstrapRole::First => return Err(ServiceError::InvalidParam),
        BootstrapRole::Postcar => RegionKind::BootstrapPostcar,
        BootstrapRole::Mainstage => RegionKind::BootstrapMainstage,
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
) -> Result<&'static PostcarMtrrStash, ServiceError> {
    use fstart_arch::x86::boot::car_teardown::POSTCAR_STASH_ADDR;
    // SAFETY: Intel's fixed flow reserves this low-DRAM page across CAR teardown.
    let stash = unsafe { &*(POSTCAR_STASH_ADDR as *const PostcarMtrrStash) };
    let bios = geometry.region(RegionKind::Firmware)?;
    if !stash.valid_header()
        || stash.image_base < bios.base
        || stash.image_base + stash.image_size > bios.end().ok_or(ServiceError::InvalidParam)?
        || (cfg!(target_arch = "x86")
            && (stash.image_base != bios.base || stash.image_size != bios.size))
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
        BootstrapRole::First => return Err(ServiceError::InvalidParam),
        BootstrapRole::Postcar => CachedStage::Postcar,
        BootstrapRole::Mainstage => CachedStage::Mainstage,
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
pub(crate) fn mount_intel_ffs(stash: &PostcarMtrrStash) -> Result<(), ServiceError> {
    use fstart_core::services::boot_media::MemoryMapped;
    use fstart_ffs::root::DirectoryRef;
    let image_base = stash.image_base;
    let image_size = usize::try_from(stash.image_size).map_err(|_| ServiceError::InvalidParam)?;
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

/// The legacy FFS contains the mutable prefix. The split prolog puts it
/// below every FFS, so check against the beginning of the first copy.
pub(crate) fn reserved_flash(name: &str, offset: u32, size: u32) -> bool {
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    {
        let _ = name;
        let Ok(config) = prolog() else {
            return false;
        };
        let Ok(geometry) = IntelBootLayout::current(2) else {
            return false;
        };
        let Ok(bios) = geometry.region(RegionKind::Firmware) else {
            return false;
        };
        let first = fstart_stage::slot::SlotLayout::from_prolog(&config)
            .map_or(config.region_base.get(), |layout| {
                config.flash_base.get() + u64::from(layout.start())
            });
        bios.base + u64::from(offset) + u64::from(size) <= first
    }
    #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
    fstart_stage::ffs::mounted().is_some_and(|ffs| ffs.has_raw_region(name, offset, size, 0xff))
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

/// Compute the physical DRAM window for CrabEFI's deferred variable journal
/// right after the firmware store window.
#[cfg(feature = "bundle")]
pub(crate) fn deferred_buffer_region(
    geometry: IntelBootLayout<'static>,
) -> Result<fstart_core::layout::Region, ServiceError> {
    use crate::facts::DEFERRED_BUFFER_SIZE;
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
        let in_ram = e820
            .entries()
            .iter()
            .any(|entry| entry.is_ram() && entry.addr <= deferred.base && entry.end() >= end);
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
    // The real-mode vectors and the BDA with the S3 wake trampoline, and the
    // EBDA with the RSDP. Most northbridges leave them out of RAM already.
    for (base, size) in [
        (0, fstart_arch::x86::boot::LOW_SCRATCH_START),
        (
            fstart_acpi::platform::x86::EBDA_BASE as u64,
            fstart_acpi::platform::x86::EBDA_SIZE as u64,
        ),
    ] {
        e820.reserve_range_as(base, size, E820Kind::Reserved)?;
    }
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
    use fstart_core::services::memory_detect::MAX_E820_ENTRIES;
    use fstart_stage::boot::MemoryPolicy;
    let mut writable = heapless::Vec::<MemoryWindow, MAX_E820_ENTRIES>::new();
    let mut reserved = heapless::Vec::<MemoryWindow, { MAX_E820_ENTRIES + 16 }>::new();
    for entry in entries.iter().filter(|entry| entry.size != 0) {
        let window = MemoryWindow {
            start: entry.addr,
            size: entry.size,
        };
        if entry.is_ram() {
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
