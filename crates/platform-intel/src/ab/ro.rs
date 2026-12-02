// SPDX-License-Identifier: MIT OR Apache-2.0
//! Intel XIP RO selector stage (`ro` -> XIP `romstage` via 4 KiB CAR aliasing).
//!
//! Runs from the top-aligned immutable RO flash bank with Cache-as-RAM (CAR).
//! Brings up early chipset decode + serial console, opens a bounded SPI handle
//! over `SLOT_STATE` only, runs the shared [`fstart_stage::slot::ro::run`]
//! flow (selecting `RW_A` or `RW_B`, authenticating its signed `Root` against
//! RO's patched `FSTART_TRUST`, and streaming SHA-256 over the uncompressed
//! 4 KiB-aligned `romstage` in place), builds [`XipAliasTables`] at
//! `CAR_BASE + 0x0000`, writes [`IntelAbCarHandoff`] at `CAR_BASE + 0x4000`,
//! and switches CR3 + jumps to `B::Platform::XIP_ALIAS_VADDR`.

use super::handoff::{CAR_HANDOFF_MAGIC, CAR_HANDOFF_VERSION, IntelAbCarHandoff};
use super::{
    CAR_ALIAS_TABLES_OFFSET, CAR_GUARD_PAGE_OFFSET, CAR_HANDOFF_OFFSET, CAR_RO_PREFIX_SIZE,
    ROMSTAGE_XIP_SIZE,
};
use crate::{IntelBoard, IntelChipsetConfig, IntelEarlyPlatform, IntelPlatform};
use fstart_arch::x86::boot::paging::{
    CarProtection, XipAliasTables, build_xip_alias_tables, read_cr3, switch_cr3_and_jump,
};
use fstart_core::Compression;
use fstart_core::ffs::trust::{TRUST_SIZE, TrustBlock};
use fstart_core::services::ConsoleDevice;
use fstart_core::services::boot_media::{BootMedia, MemoryMapped};
use fstart_driver_intel::baytrail::spi::{BaytrailSpi, SECTOR_SIZE};
use fstart_driver_intel::{IntelNorthbridgeDriver, IntelSouthbridgeDriver};
use fstart_ffs::root::{BootstrapDescriptor, BootstrapRole};
use fstart_ffs::slot_state::{SlotExtent, SlotLayout};
use fstart_log::StaticConsole;
use fstart_stage::boot::{LoadError, MemoryPolicy, MemoryWindow};
use fstart_stage::slot::ro::{self, RoPolicy, TpmFloorPolicy};
use sha2::{Digest, Sha256};
use zerocopy::byteorder::{U32, U64};

type Nb<B> = <<B as crate::IntelBoardFacts>::Platform as IntelEarlyPlatform>::Northbridge;
type Sb<B> = <<B as crate::IntelBoardFacts>::Platform as IntelEarlyPlatform>::Southbridge;

const LABEL: &str = "intel-ab ro";
const VERIFY_CHUNK: usize = 1024;
const ROLLBACK_FLOOR_NV_INDEX: u32 = 0x0146_5301;

struct NoTpm;

impl fstart_driver_tpm::Transport for NoTpm {
    fn transmit(
        &mut self,
        _cmd: &[u8],
        _resp: &mut [u8],
    ) -> Result<usize, fstart_driver_tpm::Error> {
        Err(fstart_driver_tpm::Error::Timeout)
    }

    fn wait_ms(&mut self, _ms: u32) {}
}

struct VerifiedXipRomstage {
    data_offset: u32,
    data_size: u32,
}

fn halt() -> ! {
    fstart_log::flush();
    fstart_arch::x86::boot::halt()
}

fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn bios_flash_offset(flash: fstart_core::FlashLayout) -> Option<u32> {
    match flash {
        fstart_core::FlashLayout::IntelIfd(ifd) => ifd.bios_region().map(|r| r.offset),
        fstart_core::FlashLayout::X86Legacy(_) => Some(0),
    }
}

/// Verify an uncompressed, 4 KiB-aligned XIP `romstage` directly in `slot_media`
/// without copying it to DRAM. Uses a 1 KiB stack buffer to stay well inside CAR.
fn verify_xip_romstage<M: BootMedia + ?Sized>(
    slot_media: &M,
    descriptor: &BootstrapDescriptor,
    memory: &MemoryPolicy<'_>,
) -> Result<VerifiedXipRomstage, LoadError> {
    let window = memory
        .writable
        .first()
        .copied()
        .ok_or(LoadError::MemoryPolicy)?;
    if descriptor.role != BootstrapRole::Romstage
        || descriptor.compression != Compression::None
        || descriptor.load_addr != window.start
        || descriptor.entry_offset != 0
        || descriptor.stored_size == 0
        || descriptor.stored_size != descriptor.loaded_size
        || !descriptor.offset.is_multiple_of(4096)
        || !descriptor.stored_size.is_multiple_of(4096)
        || descriptor.stored_size > window.size
    {
        return Err(LoadError::Bounds);
    }

    let data_offset = u32::try_from(descriptor.offset).map_err(|_| LoadError::Bounds)?;
    let data_size = u32::try_from(descriptor.stored_size).map_err(|_| LoadError::Bounds)?;

    let mut hasher = Sha256::new();
    let mut buf = [0u8; VERIFY_CHUNK];
    let mut remaining = data_size as usize;
    let mut offset = data_offset as usize;
    while remaining > 0 {
        let take = remaining.min(VERIFY_CHUNK);
        slot_media
            .read_at(offset, &mut buf[..take])
            .map_err(|_| LoadError::Io)?;
        hasher.update(&buf[..take]);
        offset = offset.checked_add(take).ok_or(LoadError::Bounds)?;
        remaining -= take;
    }
    let digest: [u8; 32] = hasher.finalize().into();
    if !ct_eq_32(&digest, &descriptor.stored_digest) {
        return Err(LoadError::StoredDigest);
    }
    if !ct_eq_32(&digest, &descriptor.loaded_digest) {
        return Err(LoadError::LoadedDigest);
    }
    Ok(VerifiedXipRomstage {
        data_offset,
        data_size,
    })
}

/// Run the immutable Intel XIP RO selector stage and transfer control to the
/// selected RW slot's XIP `romstage` via CAR-resident 4 KiB page-table aliases.
pub fn run<B: IntelBoard, C: ConsoleDevice + 'static>(
    slot: &'static StaticConsole<C>,
    console_cfg: C::Config,
) -> ! {
    let Ok(geometry) = crate::layout::IntelBootLayout::current(0) else {
        halt();
    };
    let (Ok(mut northbridge), Ok(mut southbridge)) = (
        Nb::<B>::new_from_config(B::CONFIG.northbridge()),
        Sb::<B>::new_from_config(B::CONFIG.southbridge()),
    ) else {
        halt();
    };
    if northbridge.pre_console_init().is_err() || southbridge.pre_console_init().is_err() {
        halt();
    }
    let Ok(mut console) = C::new(console_cfg) else {
        halt();
    };
    if console.init().is_err() {
        halt();
    }
    slot.install(console);

    let t0 = fstart_arch::x86::timestamp_us();
    fstart_log::info!(
        "{}: entered ({} / {} console ready)",
        LABEL,
        B::Platform::NAME,
        C::NAME
    );

    let Some(ab) = B::FACTS.ab else {
        fstart_log::error!("{}: board has no AbConfig", LABEL);
        halt();
    };
    let Ok((firmware_base, firmware_size)) = geometry.firmware() else {
        fstart_log::error!("{}: missing firmware geometry", LABEL);
        halt();
    };
    let Ok(bios_size) = u32::try_from(firmware_size) else {
        fstart_log::error!("{}: firmware size exceeds u32", LABEL);
        halt();
    };
    let Some(bios_flash_off) = bios_flash_offset(B::FACTS.flash) else {
        fstart_log::error!("{}: missing BIOS region in FlashLayout", LABEL);
        halt();
    };

    // Read build-patched TrustBlock from immutable RO flash via volatile byte
    // reads so LLVM cannot constant-fold the link-time placeholder.
    let trust_slice = fstart_stage::anchor::fstart_trust_bytes();
    let mut trust_bytes = [0u8; TRUST_SIZE];
    for (dst, src) in trust_bytes.iter_mut().zip(trust_slice.iter()) {
        // SAFETY: immutable build-patched static in ROM; mmio::read8 prevents
        // the compiler from folding the link-time placeholder bytes.
        *dst = unsafe { fstart_core::mmio::read8(src as *const u8) };
    }
    let Some(trust) = TrustBlock::parse(&trust_bytes).filter(|t| t.key_count.get() > 0) else {
        fstart_log::error!("{}: invalid or unpatched FSTART_TRUST", LABEL);
        halt();
    };

    let layout = SlotLayout::RoAB {
        state_sector_0: ab.state_sector_0,
        state_sector_1: ab.state_sector_1,
        slot_a: SlotExtent {
            offset: ab.slot_a_offset,
            size: ab.slot_a_size,
        },
        slot_b: SlotExtent {
            offset: ab.slot_b_offset,
            size: ab.slot_b_size,
        },
    };

    // RO may only write the two SLOT_STATE journal sectors via Bay Trail HSEQ SPI.
    let state_min = ab.state_sector_0.min(ab.state_sector_1);
    let state_max_end = ab
        .state_sector_0
        .max(ab.state_sector_1)
        .saturating_add(SECTOR_SIZE);
    let state_span = state_max_end.saturating_sub(state_min);
    let Ok(mut spi_state) = BaytrailSpi::new(bios_flash_off, state_min, state_span) else {
        fstart_log::error!("{}: BaytrailSpi init failed (FREG1/bounds)", LABEL);
        halt();
    };

    // SAFETY: `firmware_base..firmware_base + firmware_size` is the board's
    // memory-mapped BIOS region below 4 GiB, identity-mapped read-only.
    let media = unsafe { MemoryMapped::from_raw_addr(firmware_base, firmware_size) };

    let alias_vaddr = B::Platform::XIP_ALIAS_VADDR;
    let policy = RoPolicy {
        flash_capacity: bios_size,
        stage_window: MemoryWindow {
            start: alias_vaddr,
            size: ROMSTAGE_XIP_SIZE,
        },
        stage_role: BootstrapRole::Romstage,
        require_uncompressed: true,
        provisioned: ab.provisioned,
        tpm: if ab.require_tpm {
            TpmFloorPolicy::Required { provision: true }
        } else {
            TpmFloorPolicy::Disabled
        },
        rollback_nv_index: ROLLBACK_FLOOR_NV_INDEX,
    };

    let mut no_tpm: Option<&mut NoTpm> = None;
    let boot = match ro::run(
        LABEL,
        layout,
        &trust,
        &policy,
        &mut spi_state,
        &media,
        no_tpm.as_deref_mut(),
        &mut |slot_media, descriptor, memory| verify_xip_romstage(slot_media, descriptor, memory),
    ) {
        Ok(boot) => boot,
        Err(_) => halt(),
    };

    // Extract verified Postcar descriptor from RO-authenticated Root.
    let Some(postcar_desc) = boot
        .root
        .descriptors()
        .into_iter()
        .flatten()
        .find(|d| d.role == BootstrapRole::Postcar)
    else {
        fstart_log::error!("{}: RW slot Root missing Postcar descriptor", LABEL);
        halt();
    };

    let Some(slot_mmio_base) = firmware_base.checked_add(u64::from(boot.extent.offset)) else {
        fstart_log::error!("{}: slot MMIO base overflow", LABEL);
        halt();
    };
    let Some(romstage_phys) = slot_mmio_base.checked_add(u64::from(boot.stage.data_offset)) else {
        fstart_log::error!("{}: romstage physical address overflow", LABEL);
        halt();
    };
    let ro_cr3 = read_cr3();

    // Build 4 KiB read-only XIP alias tables in CAR_BASE + 0x0000..0x6000
    // mapping per-platform VA `alias_vaddr` (>= 4 GiB) to the active slot's
    // romstage in flash MMIO, marking the CAR prefix read-only and unmapping
    // the guard page at `CAR_BASE + 0x7000`.
    let alias_tables_addr = B::Platform::CAR_BASE + CAR_ALIAS_TABLES_OFFSET;
    // SAFETY: CAR_BASE..CAR_BASE+0x6000 is reserved by the RO and romstage
    // linker scripts (writable CAR starts at CAR_BASE + 0x8000).
    let alias_tables = unsafe { &mut *(alias_tables_addr as *mut XipAliasTables) };
    let car_prot = CarProtection {
        ro_base: B::Platform::CAR_BASE,
        ro_size: CAR_RO_PREFIX_SIZE,
        guard_page: B::Platform::CAR_BASE + CAR_GUARD_PAGE_OFFSET,
    };
    let Ok(alias_cr3) = (unsafe {
        build_xip_alias_tables(
            alias_tables,
            ro_cr3,
            alias_vaddr,
            romstage_phys,
            u64::from(boot.stage.data_size),
            Some(car_prot),
        )
    }) else {
        fstart_log::error!("{}: failed to build XIP alias page tables", LABEL);
        halt();
    };

    let ro_verify_us = fstart_arch::x86::timestamp_us().saturating_sub(t0);

    // Publish CAR handoff at CAR_BASE + 0x6000 for XIP romstage (before CR0.WP
    // + alias_cr3 make the CAR prefix read-only).
    let handoff = IntelAbCarHandoff {
        magic: CAR_HANDOFF_MAGIC,
        version: U32::new(CAR_HANDOFF_VERSION),
        ro_cr3: U64::new(ro_cr3),
        slot_mmio_base: U64::new(slot_mmio_base),
        slot_size: U32::new(boot.extent.size),
        bios_flash_offset: U32::new(bios_flash_off),
        ro_verify_us: U64::new(ro_verify_us),
        tpm_present: u8::from(boot.tpm_present),
        reserved: [0; 3],
        ro_size: U32::new(ab.ro_size),
        tpm_floor: U64::new(boot.tpm_floor),
        image_family: boot.root.root().image_family,
        security_version: U64::new(boot.root.root().security_version),
        postcar_descriptor: postcar_desc.encode(),
        directory_ref: boot.root.directory().encode(),
        slot: boot.handoff(layout),
        trust_bytes,
    };
    let handoff_addr = B::Platform::CAR_BASE + CAR_HANDOFF_OFFSET;
    // SAFETY: CAR_BASE + 0x6000..0x7000 is reserved by the RO and romstage
    // linker scripts exclusively for IntelAbCarHandoff.
    unsafe {
        core::ptr::write_volatile(handoff_addr as *mut IntelAbCarHandoff, handoff);
    }

    fstart_log::info!(
        "{}: aliasing slot {} romstage {:#x} ({} B) -> {:#x}, jumping (RO verify {} ms)",
        LABEL,
        boot.slot.name(),
        romstage_phys,
        boot.stage.data_size,
        alias_vaddr,
        ro_verify_us / 1000,
    );
    fstart_log::flush();

    // SAFETY: `alias_cr3` preserves the full 4 GiB identity map (with CAR
    // prefix read-only + guard page) and maps `alias_vaddr` read-only to the
    // verified `romstage` bytes starting at `_start_romstage`.
    unsafe { switch_cr3_and_jump(alias_cr3, alias_vaddr) }
}
