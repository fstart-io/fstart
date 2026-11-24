// SPDX-License-Identifier: MIT OR Apache-2.0
//! Intel XIP `romstage` A/B handoff to `postcar`.
//!
//! `romstage` reuses [`crate::bootblock::Bootblock`] for console bring-up,
//! early chipset init, SPD selection, native DDR3 training, and post-DRAM init,
//! then calls [`load_postcar`] to:
//! 1. Read [`IntelAbCarHandoff`] from `CAR_BASE + 0x4000`.
//! 2. Create `fstart_store` in trained DRAM and persist [`IntelAbStoreHandoff`]
//!    under `fstart_store::tag::SLOT_HANDOFF`.
//! 3. Verify the active slot's `FSMZ` directory against RO's verified
//!    `DirectoryRef` digest and parse it zero-alloc via `DirectoryView` to
//!    extract `ramstage`'s `BootstrapDescriptor` and optional microcode bounds.
//! 4. Verify and load `postcar` from the active RW slot into DRAM.
//! 5. Write `PostcarMtrrStash` with `image_base = slot_mmio_base`,
//!    `image_size = slot_size`, and `restore_cr3 = handoff.ro_cr3` so
//!    `_start_postcar` restores immutable ROM page tables before `_car_teardown`.

use super::CAR_HANDOFF_OFFSET;
use super::handoff::{IntelAbCarHandoff, IntelAbStoreHandoff};
use crate::bootblock::{Bootblock, Dram};
use crate::{IntelBoard, IntelPlatform};
use fstart_arch::x86::boot::car_teardown::{
    BOOT_FLAG_S3_RESUME, PostcarBootContext, write_postcar_stash_with_image,
};
use fstart_core::ffs::locator::{LOCATOR_MAGIC, LOCATOR_SIZE, LOCATOR_VERSION, LocatorBlock};
use fstart_core::layout::RegionKind;
use fstart_core::services::ServiceError;
use fstart_core::services::boot_media::MemoryMapped;
use fstart_core::services::memory_detect::MemoryDetector;
use fstart_driver_intel::{BootPath, IntelNorthbridgeDriver};
use fstart_ffs::directory::DirectoryView;
use fstart_ffs::root::{BootstrapDescriptor, BootstrapRole, DirectoryRef, ROOT_SIZE};
use sha2::{Digest, Sha256};
use zerocopy::IntoBytes;
use zerocopy::byteorder::U32;

const TIMESTAMP_CAPACITY: usize = 96;
const MAX_DIRECTORY_SIZE: u64 = 64 * 1024;

fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// Read the active slot's `FSMZ` directory directly from the memory-mapped
/// active RW slot, verify its SHA-256 against `dir_ref.digest`, and extract:
/// - `ramstage` [`BootstrapDescriptor`] (`BootstrapRole::Mainstage`)
/// - optional `cpu_microcode_blob.bin` `(offset, size)` within the slot.
fn resolve_from_verified_directory(
    slot_mmio_base: u64,
    slot_size: u32,
    dir_ref: &DirectoryRef,
) -> Result<(BootstrapDescriptor, (u32, u32)), ServiceError> {
    dir_ref
        .validate(u64::from(slot_size), MAX_DIRECTORY_SIZE)
        .map_err(|_| ServiceError::InvalidParam)?;
    let dir_addr = slot_mmio_base
        .checked_add(u64::from(dir_ref.offset))
        .ok_or(ServiceError::InvalidParam)?;
    let dir_len = dir_ref.size as usize;
    // SAFETY: `slot_mmio_base..+slot_size` is the identity-mapped active RW slot
    // inside the board's BIOS region; `dir_ref.validate` verified bounds.
    let dir_bytes = unsafe { core::slice::from_raw_parts(dir_addr as *const u8, dir_len) };

    let digest: [u8; 32] = Sha256::digest(dir_bytes).into();
    if !ct_eq_32(&digest, &dir_ref.digest) {
        fstart_log::error!("intel-ab romstage: FSMZ directory digest mismatch");
        return Err(ServiceError::HardwareError);
    }

    let dir = DirectoryView::parse(dir_bytes).map_err(|_| ServiceError::InvalidParam)?;
    let ramstage_file = dir
        .find_file_by_name(crate::RAMSTAGE_NAME)
        .map_err(|_| ServiceError::InvalidParam)?;
    let ramstage_desc = ramstage_file
        .to_bootstrap_descriptor(BootstrapRole::Mainstage)
        .map_err(|_| ServiceError::InvalidParam)?;

    let microcode = dir
        .find_file_by_name("cpu_microcode_blob.bin")
        .ok()
        .and_then(|file| {
            let [seg] = file.segments() else {
                return None;
            };
            if seg.stored_size() == 0 || seg.offset() == 0 {
                return None;
            }
            Some((seg.offset(), seg.stored_size()))
        })
        .unwrap_or((0, 0));

    Ok((ramstage_desc, microcode))
}

/// Complete the XIP `romstage` phase after DRAM init: persist A/B handoff into
/// `fstart_store`, load verified `postcar` from the active RW slot, write
/// `PostcarMtrrStash` (including `restore_cr3` to drop CAR alias tables before
/// `_car_teardown`), and jump to `postcar`.
pub fn load_postcar<B: IntelBoard>(mut bb: Bootblock<B, Dram>) -> ! {
    match load_postcar_inner(&mut bb) {
        Ok(never) => match never {},
        Err(_) => bb.fail("ab postcar load"),
    }
}

fn load_postcar_inner<B: IntelBoard>(
    bb: &mut Bootblock<B, Dram>,
) -> Result<core::convert::Infallible, ServiceError> {
    let handoff_addr = B::Platform::CAR_BASE + CAR_HANDOFF_OFFSET;
    // SAFETY: `ro` populated `IntelAbCarHandoff` at `CAR_BASE + 0x4000`, which
    // is preserved outside `romstage`'s writable CAR (`CAR_BASE + 0x5000..`).
    let car_handoff = unsafe { core::ptr::read_volatile(handoff_addr as *const IntelAbCarHandoff) };
    if !car_handoff.valid() {
        fstart_log::error!("intel-ab romstage: invalid CAR handoff");
        return Err(ServiceError::InvalidParam);
    }

    let geometry = bb.geometry();
    let boot_path = bb.boot_path();
    let (firmware_base, firmware_size) = geometry.firmware()?;
    let fw_end = firmware_base
        .checked_add(firmware_size as u64)
        .ok_or(ServiceError::InvalidParam)?;
    let slot_mmio_base = car_handoff.slot_mmio_base.get();
    let slot_size = car_handoff.slot_size.get();
    let slot_end = slot_mmio_base
        .checked_add(u64::from(slot_size))
        .ok_or(ServiceError::InvalidParam)?;
    if slot_mmio_base < firmware_base || slot_end > fw_end {
        fstart_log::error!("intel-ab romstage: active slot outside BIOS window");
        return Err(ServiceError::InvalidParam);
    }

    let postcar_load_addr = geometry.region(RegionKind::BootstrapPostcar)?.base;
    let ramstage_load_addr = geometry.region(RegionKind::BootstrapMainstage)?.base;
    let dram_end = geometry
        .region(RegionKind::BootstrapRam)?
        .end()
        .ok_or(ServiceError::InvalidParam)?;
    let ram_end = dram_end.min(bb.northbridge().total_ram_bytes()?);

    let mut store = crate::store::bootblock(geometry, ram_end, boot_path == BootPath::S3Resume)?;
    crate::store::move_timestamps(&mut store, TIMESTAMP_CAPACITY);
    crate::memory_info::publish(&mut store, bb.northbridge().memory_info().as_ref())?;

    // Persist A/B handoff across CAR teardown for `ramstage`.
    let store_handoff = IntelAbStoreHandoff::from_car(&car_handoff);
    let entry = store
        .add(
            fstart_store::tag::SLOT_HANDOFF,
            core::mem::size_of::<IntelAbStoreHandoff>(),
            3,
        )
        .map_err(|_| ServiceError::InvalidParam)?;
    let entry_addr = store.address(&entry);
    // SAFETY: newly allocated store entry in trained DRAM with exact size.
    unsafe {
        core::ptr::copy_nonoverlapping(
            store_handoff.as_bytes().as_ptr(),
            entry_addr as *mut u8,
            core::mem::size_of::<IntelAbStoreHandoff>(),
        );
    }

    fstart_arch::x86::boot::enable_boot_media_rom_cache();
    let slot_size_usize = usize::try_from(slot_size).map_err(|_| ServiceError::InvalidParam)?;
    // SAFETY: active RW slot inside the board's memory-mapped BIOS region.
    let slot_media = unsafe { MemoryMapped::from_raw_addr(slot_mmio_base, slot_size_usize) };

    let postcar_desc = BootstrapDescriptor::parse(&car_handoff.postcar_descriptor)
        .map_err(|_| ServiceError::InvalidParam)?;
    let dir_ref =
        DirectoryRef::parse(&car_handoff.directory_ref).map_err(|_| ServiceError::InvalidParam)?;
    let (ramstage_desc, (ucode_offset, ucode_size)) =
        resolve_from_verified_directory(slot_mmio_base, slot_size, &dir_ref)?;

    let postcar_window = crate::boot::bootstrap_window(
        &postcar_desc,
        BootstrapRole::Postcar,
        postcar_load_addr,
        ram_end,
        geometry,
    )?;
    crate::boot::bootstrap_window(
        &ramstage_desc,
        BootstrapRole::Mainstage,
        ramstage_load_addr,
        ram_end,
        geometry,
    )?;
    let reserved = crate::boot::running_reservations(geometry)?;

    fstart_timestamp::add(fstart_timestamp::id::LOAD_POSTCAR);
    let verified = crate::boot::load_stage_with_cache(
        &slot_media,
        &postcar_desc,
        postcar_window,
        &reserved,
        &mut store,
        boot_path == BootPath::S3Resume,
        const { fstart_stage::boot::codec(crate::compression::POSTCAR) },
    )?;

    // Synthesize a valid LocatorBlock scoped to the active RW slot so postcar,
    // ramstage, MemoryMappedFfs::mount(), and AP microcode loading work unchanged.
    let locator = LocatorBlock {
        magic: LOCATOR_MAGIC,
        version: U32::new(LOCATOR_VERSION),
        root_offset: U32::new(0),
        root_size: U32::new(ROOT_SIZE as u32),
        total_image_size: U32::new(slot_size),
        anchor_offset: U32::new(0),
        microcode_offset: U32::new(ucode_offset),
        microcode_size: U32::new(ucode_size),
        image_offset: U32::new(0),
    };
    let mut locator_bytes = [0u8; LOCATOR_SIZE];
    locator.write_to(&mut locator_bytes);

    let boot_flags = if boot_path == BootPath::S3Resume {
        BOOT_FLAG_S3_RESUME
    } else {
        0
    };
    let published = unsafe {
        write_postcar_stash_with_image(
            ram_end,
            firmware_base,
            firmware_size as u64,
            slot_mmio_base,
            u64::from(slot_size),
            car_handoff.ro_cr3.get(),
            PostcarBootContext {
                descriptor: ramstage_desc.encode(),
                directory: dir_ref.encode(),
                image_family: car_handoff.image_family,
                security_version: car_handoff.security_version.get(),
                locator: locator_bytes,
                boot_flags,
                log_level: fstart_log::option::value(fstart_log::max_level()),
            },
        )
    };
    if !published {
        return Err(ServiceError::HardwareError);
    }

    let slot_name = car_handoff.slot.slot().map_or("?", |s| s.name());
    fstart_log::info!(
        "intel-ab romstage: slot {} jumping to {} at {:#x} (restore_cr3={:#x})",
        slot_name,
        crate::POSTCAR_STAGE_NAME,
        verified.entry(),
        car_handoff.ro_cr3.get(),
    );
    crate::store::write_back(&store);
    fstart_arch::x86::boot::jump_to(verified.entry())
}
