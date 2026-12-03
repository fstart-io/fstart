// SPDX-License-Identifier: MIT OR Apache-2.0
//! Generic Intel XIP A/B `romstage` support:
//! - reads [`ActiveSlotHandoff`] from the `%rdi` pointer passed by RO;
//! - persists [`ActiveSlotHandoff`] into `fstart_store`
//!   ([`fstart_store::tag::SLOT_HANDOFF`]), publishes the active RW slot's
//!   `LocatorBlock` (so `ramstage` MP init applies updatable microcode after
//!   CAR teardown, as Silvermont NEM forbids microcode loads in CAR), loads
//!   `postcar` from the active slot's signed `Root`, and stashes `restore_cr3`
//!   so `postcar` restores ROM's identity page tables before CAR teardown.

use super::{CAR_PREFIX_HANDOFF_SIZE, CAR_PREFIX_TABLES_SIZE, IntelTail, rom_phys_addr};
use crate::{IntelBoard, IntelPlatform};
use fstart_core::ffs::locator::{LOCATOR_MAGIC, LOCATOR_SIZE, LOCATOR_VERSION, LocatorBlock};
use fstart_core::layout::RegionKind;
use fstart_core::services::{BootMedia, ServiceError};
use fstart_driver_intel::BootPath;
use fstart_ffs::directory::DirectoryView;
use fstart_ffs::root::{BootstrapRole, ROOT_SIZE, Root};
use fstart_stage::root::MAX_DIRECTORY_SIZE;
use fstart_stage::slot::ActiveSlotHandoff;
use zerocopy::{FromBytes, IntoBytes};

/// Validated CAR handoff plus derived active-slot physical flash window.
pub(crate) struct VerifiedCarHandoff {
    pub handoff: ActiveSlotHandoff,
    pub tail: IntelTail,
    pub slot_phys_base: u64,
    pub slot_size: usize,
}

/// Read and validate [`ActiveSlotHandoff`] + [`IntelTail`] from the `%rdi`
/// pointer passed by RO into `_start_romstage`.
pub(crate) fn read_car_handoff<B: IntelBoard>(
    handoff_addr: usize,
) -> Result<VerifiedCarHandoff, ServiceError> {
    let expected = (B::Platform::CAR_BASE + CAR_PREFIX_TABLES_SIZE) as usize;
    if handoff_addr != expected
        || core::mem::size_of::<ActiveSlotHandoff>() > CAR_PREFIX_HANDOFF_SIZE as usize
    {
        return Err(ServiceError::InvalidParam);
    }
    // SAFETY: RO wrote a valid `ActiveSlotHandoff` to this reserved CAR page
    // and marked it read-only (`CR0.WP=1`) before entering `_start_romstage`.
    let handoff = unsafe { ActiveSlotHandoff::read_from_addr(handoff_addr as u64) }
        .ok_or(ServiceError::InvalidParam)?;
    let layout = handoff.layout().ok_or(ServiceError::InvalidParam)?;
    let _ = handoff.trust_block().ok_or(ServiceError::InvalidParam)?;
    let slot = fstart_ffs::slot_state::Slot::from_u8(handoff.active_slot)
        .ok_or(ServiceError::InvalidParam)?;
    let extent = layout.extent(slot).ok_or(ServiceError::InvalidParam)?;
    let tail = IntelTail::read_from_bytes(&handoff.platform_tail)
        .map_err(|_| ServiceError::InvalidParam)?;
    let flash_size = tail.flash_size.get();
    let ro_offset = tail.ro_offset.get();
    let ro_size = tail.ro_size.get();
    let restore_cr3 = tail.restore_cr3.get();
    if flash_size == 0 || ro_size == 0 || !restore_cr3.is_multiple_of(4096) {
        return Err(ServiceError::InvalidParam);
    }
    let ro_phys_base = rom_phys_addr(flash_size, ro_offset);
    let ro_phys_end = ro_phys_base
        .checked_add(u64::from(ro_size))
        .ok_or(ServiceError::InvalidParam)?;
    if restore_cr3 < ro_phys_base || restore_cr3 >= ro_phys_end {
        return Err(ServiceError::InvalidParam);
    }
    let slot_phys_base = rom_phys_addr(flash_size, extent.offset);
    let slot_size = usize::try_from(extent.size).map_err(|_| ServiceError::InvalidParam)?;
    Ok(VerifiedCarHandoff {
        handoff,
        tail,
        slot_phys_base,
        slot_size,
    })
}

/// Authenticate the active RW slot's `Root` against RO's read-only
/// `handoff.root_digest` and return the parsed `Root` + zero-copy directory slice.
fn read_authenticated_root_and_dir<'a>(
    slot_media: &'a fstart_core::services::boot_media::MemoryMapped,
    expected_root_digest: &[u8; 32],
) -> Result<(Root, &'a [u8]), ServiceError> {
    // RO already verified the active slot's Root Ed25519 signature against RO's
    // TrustBlock and pinned `handoff.root_digest` in read-only CAR. Verify the
    // 512-byte Root against `handoff.root_digest` via SHA-256 (avoids pulling a
    // ~14 KiB Ed25519 frame onto CAR's 12 KiB stack).
    let root_bytes = slot_media
        .map(0, ROOT_SIZE)
        .ok_or(ServiceError::HardwareError)?;
    let digest: [u8; 32] = <sha2::Sha256 as sha2::Digest>::digest(root_bytes).into();
    if digest != *expected_root_digest {
        return Err(ServiceError::HardwareError);
    }
    let root = Root::parse(root_bytes).map_err(|_| ServiceError::InvalidParam)?;
    let dir_ref = root.directory;
    let dir_size = usize::try_from(dir_ref.size).map_err(|_| ServiceError::InvalidParam)?;
    if dir_size == 0 || dir_size > MAX_DIRECTORY_SIZE as usize {
        return Err(ServiceError::InvalidParam);
    }
    let dir_slice = slot_media
        .map(dir_ref.offset as usize, dir_size)
        .ok_or(ServiceError::HardwareError)?;
    dir_ref
        .verify_bytes(dir_slice)
        .map_err(|_| ServiceError::HardwareError)?;
    Ok((root, dir_slice))
}

/// Publish [`ActiveSlotHandoff`] into `store` (DRAM), authenticate `postcar`
/// and `ramstage` from the active RW slot, load `postcar` into DRAM, and jump
/// to it (stashing `tail.restore_cr3` for `_start_postcar`).
pub(crate) fn load_postcar_ab<B: IntelBoard>(
    handoff_addr: usize,
    geometry: crate::layout::IntelBootLayout<'static>,
    boot_path: BootPath,
    ram_end: u64,
    store: &mut fstart_store::Store,
) -> Result<core::convert::Infallible, ServiceError> {
    let car = read_car_handoff::<B>(handoff_addr)?;
    let restore_cr3 = car.tail.restore_cr3.get();

    // Persist `ActiveSlotHandoff` in the DRAM firmware store so `ramstage` can
    // reopen `RwSession` after CAR teardown wipes CAR.
    let handoff_bytes = car.handoff.as_bytes();
    let entry = match store.find(fstart_store::tag::SLOT_HANDOFF) {
        Some(existing) if existing.len() == handoff_bytes.len() => existing,
        Some(_) => return Err(ServiceError::InvalidParam),
        None => store
            .add(fstart_store::tag::SLOT_HANDOFF, handoff_bytes.len(), 3)
            .map_err(|_| ServiceError::InvalidParam)?,
    };
    // SAFETY: `store.bytes_mut(&entry)` is exclusively owned DRAM in the store.
    unsafe { store.bytes_mut(&entry) }.copy_from_slice(handoff_bytes);

    let (firmware_base, firmware_size) = geometry.firmware()?;
    let postcar_load_addr = geometry.region(RegionKind::BootstrapPostcar)?.base;
    let ramstage_load_addr = geometry.region(RegionKind::BootstrapMainstage)?.base;

    fstart_arch::x86::boot::enable_boot_media_rom_cache();
    // SAFETY: active RW slot window lies within the memory-mapped BIOS region.
    let slot_media = unsafe {
        fstart_core::services::boot_media::MemoryMapped::from_raw_addr(
            car.slot_phys_base,
            car.slot_size,
        )
    };
    let (root, dir_slice) = read_authenticated_root_and_dir(&slot_media, &car.handoff.root_digest)?;
    let dir_ref = root.directory;

    let postcar = root
        .descriptors
        .iter()
        .flatten()
        .find(|d| d.role == BootstrapRole::Postcar)
        .copied()
        .ok_or(ServiceError::InvalidParam)?;
    let dir = DirectoryView::parse(dir_slice).map_err(|_| ServiceError::InvalidParam)?;
    let ramstage = dir
        .find_file_by_name(crate::RAMSTAGE_NAME)
        .map_err(|_| ServiceError::InvalidParam)?
        .to_bootstrap_descriptor(BootstrapRole::Mainstage)
        .map_err(|_| ServiceError::InvalidParam)?;
    let (ucode_off, ucode_size) = dir
        .find_file_by_name("cpu_microcode_blob.bin")
        .ok()
        .and_then(|f| {
            let seg = f.segments().first()?;
            let off = f
                .region_offset()
                .checked_add(f.entry_offset())?
                .checked_add(seg.offset())?;
            Some((off, seg.stored_size()))
        })
        .unwrap_or((0, 0));

    let postcar_window = crate::boot::bootstrap_window(
        &postcar,
        BootstrapRole::Postcar,
        postcar_load_addr,
        ram_end,
        geometry,
    )?;
    crate::boot::bootstrap_window(
        &ramstage,
        BootstrapRole::Mainstage,
        ramstage_load_addr,
        ram_end,
        geometry,
    )?;
    let reserved = crate::boot::running_reservations(geometry)?;
    fstart_timestamp::add(fstart_timestamp::id::LOAD_POSTCAR);
    let verified = crate::boot::load_stage_with_cache(
        &slot_media,
        &postcar,
        postcar_window,
        &reserved,
        store,
        boot_path == BootPath::S3Resume,
        const { fstart_stage::boot::codec(crate::compression::POSTCAR) },
    )?;

    let mut locator_bytes = [0u8; LOCATOR_SIZE];
    LocatorBlock {
        magic: LOCATOR_MAGIC,
        version: LOCATOR_VERSION.into(),
        root_offset: 0.into(),
        root_size: (ROOT_SIZE as u32).into(),
        total_image_size: (car.slot_size as u32).into(),
        anchor_offset: 0.into(),
        microcode_offset: ucode_off.into(),
        microcode_size: ucode_size.into(),
        image_offset: 0.into(),
    }
    .write_to(&mut locator_bytes);

    let boot_flags = if boot_path == BootPath::S3Resume {
        fstart_arch::x86::boot::car_teardown::BOOT_FLAG_S3_RESUME
    } else {
        0
    };
    let published = unsafe {
        fstart_arch::x86::boot::car_teardown::write_postcar_stash(
            ram_end,
            firmware_base,
            firmware_size as u64,
            fstart_arch::x86::boot::car_teardown::PostcarBootContext {
                descriptor: ramstage.encode(),
                directory: dir_ref.encode(),
                image_family: root.image_family,
                security_version: root.security_version,
                locator: locator_bytes,
                boot_flags,
                log_level: fstart_log::option::value(fstart_log::max_level()),
                image_override: Some((car.slot_phys_base, car.slot_size as u64)),
                restore_cr3,
            },
        )
    };
    if !published {
        return Err(ServiceError::HardwareError);
    }
    fstart_log::info!(
        "ab-romstage: jumping to {} at {:#x} (slot phys={:#x})",
        crate::POSTCAR_STAGE_NAME,
        verified.entry(),
        car.slot_phys_base,
    );
    crate::store::write_back(store);
    fstart_arch::x86::boot::jump_to(verified.entry())
}
