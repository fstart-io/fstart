// SPDX-License-Identifier: MIT OR Apache-2.0
//! Shared AMD RO selector core for SP3, Siena, and Zeppelin.
//!
//! Each SoC's own module (`sp3::ab`, `rs::ab`, `zeppelin::ab`) brings up its
//! early FCH, SPI100, console, and lower 16 MiB flash window, then calls
//! [`select_and_boot_rw`].

use super::{
    AB_HANDOFF_OFFSET, AB_RO_FLASH_OFFSET, AB_RW_IMAGE_OFFSET, AB_RW_IMAGE_SIZE, AmdTail,
    lower_half_probe,
};
use crate::board::Board;
use fstart_arch::x86::psp_reset as entry;
use fstart_core::ffs::trust::{TRUST_SIZE, TrustBlock};
use fstart_core::services::Timer;
use fstart_core::services::boot_media::MemoryMapped;
use fstart_driver_amd::ccx::tsc::Tsc;
use fstart_driver_amd::fch::spi::LockState;
use fstart_driver_amd::fch::spi::flash::{Extent, Flash};
use fstart_driver_tpm::tis::{self, Tis};
use fstart_driver_tpm::tpm20::ROLLBACK_NV_INDEX;
use fstart_ffs::root::BootstrapDescriptor;
use fstart_ffs::slot_state::{SlotLayout, TpmFloorPolicy};
use fstart_stage::boot::{Measurement, MemoryPolicy, MemoryWindow};
use fstart_stage::root::SliceBootMedia;
use fstart_stage::slot::ro::{self, RoPolicy};
use fstart_stage::slot::rw::GuardedFlash;
use portable_atomic::AtomicBool;
use zerocopy::byteorder::{U32, U64};

static RO_STATE_UNLOCKED: AtomicBool = AtomicBool::new(false);

pub(crate) fn halt() -> ! {
    fstart_log::flush();
    fstart_arch::x86::boot::halt()
}

pub(crate) fn read_phys(address: u64, buf: &mut [u8]) {
    buf.iter_mut().zip(address..).for_each(|(b, a)| {
        // SAFETY: identity-mapped flash window or early DRAM.
        *b = unsafe { fstart_core::mmio::read8(a as *const u8) };
    });
}

pub(crate) fn log_spi_lock_state(label: &str, state: LockState) {
    fstart_log::info!(
        "{}: SPI lock state: alt_spi_cs={:#x} cntrl0={:#x} restricted={:#x}/{:#x} rom_protect=[{:#x}, {:#x}, {:#x}, {:#x}]",
        label,
        state.alt_spi_cs,
        state.cntrl0,
        state.restricted_cmd,
        state.restricted_cmd2,
        state.rom_protect[0],
        state.rom_protect[1],
        state.rom_protect[2],
        state.rom_protect[3],
    );
}

/// Shared RO selector core for SP3, Siena, and Zeppelin once early FCH/SPI/
/// console and the lower 16 MiB flash window are established: caching and SPI
/// transport here, the RO flow in [`fstart_stage::slot::ro`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn select_and_boot_rw<B: Board>(
    label: &'static str,
    timer: Tsc,
    layout: SlotLayout,
    flash_size: u32,
    rom_window_base: u64,
    rom_page: u8,
    rom3_mode: u8,
    early_base: u64,
    scratch_range: (u64, u64),
) -> ! {
    const LOWER_HALF_SIZE: u64 = 0x100_0000;

    let rw_image_base = early_base + AB_RW_IMAGE_OFFSET;
    let handoff_addr = early_base + AB_HANDOFF_OFFSET;

    // Enable temporary Write-Protected (WP) MTRR over the lower 16 MiB flash
    // window BEFORE hashing and decompressing the RW slot.
    // SAFETY: BSP-only in RO before APs run; cleared with WBINVD before jump.
    let wp_enabled = match unsafe {
        fstart_arch::x86::mtrr::set_rom_window_wp(rom_window_base, LOWER_HALF_SIZE, true)
    } {
        Ok(()) => true,
        Err(_) => {
            fstart_log::warn!(
                "{}: unable to enable early WP MTRR at {:#x}",
                label,
                rom_window_base
            );
            false
        }
    };

    let t_start = timer.timestamp_us();

    let mut trust_bytes = [0u8; TRUST_SIZE];
    let trust_raw = fstart_stage::fstart_trust_bytes();
    for (dst, src) in trust_bytes.iter_mut().zip(trust_raw.iter()) {
        // SAFETY: build-patched static in RO image; volatile read prevents
        // folding link-time placeholder bytes.
        *dst = unsafe { fstart_core::mmio::read8(src as *const u8) };
    }
    let Some(trust) = TrustBlock::parse(&trust_bytes).filter(|t| t.key_count.get() > 0) else {
        fstart_log::error!("{}: missing or invalid TrustBlock", label);
        halt();
    };

    let Some(ab_cfg) = B::AB_UPDATE else {
        fstart_log::error!("{}: board has no Board::AB_UPDATE configuration", label);
        halt();
    };

    if layout.validate(AB_RO_FLASH_OFFSET).is_err() {
        fstart_log::error!("{}: invalid A/B slot layout", label);
        halt();
    }

    let (s0, s1) = layout.state_sectors();
    let (probe_off, probe_bytes) = lower_half_probe(layout, rom_window_base);
    let state_extent = Extent {
        offset: s0,
        size: (s1 - s0) + 0x1000,
    };
    // SAFETY: FCH decodes SPI100 at SPI_BASE; RO runs in DRAM and owns SPI100 exclusively.
    let Ok(raw_state_flash) = (unsafe { Flash::new(timer, state_extent, probe_off, &probe_bytes) })
    else {
        fstart_log::error!("{}: SPI100 Flash init failed", label);
        halt();
    };
    if !raw_state_flash.writable() {
        fstart_log::error!(
            "{}: SPI100 command engine is not writable; cannot update SLOT_STATE",
            label
        );
        halt();
    }
    let mut state_flash = GuardedFlash::with_base(raw_state_flash, s0, &RO_STATE_UNLOCKED);

    // SAFETY: lower 16 MiB ROM window is identity-mapped read-only flash;
    // normal loads benefit from the temporary WP MTRR.
    let rom_media =
        unsafe { MemoryMapped::from_raw_addr(rom_window_base, LOWER_HALF_SIZE as usize) };

    // Optional discrete FIFO TPM 2.0 (skipped when TPM floor is Disabled).
    // SAFETY: FCH decodes 0xfed4_0000 to LPC/eSPI TPM when fitted.
    let mut tis = unsafe { Tis::new(tis::BASE, fstart_arch::x86::Udelay) };
    let probed = if B::DISCRETE_TPM && !matches!(ab_cfg.tpm_floor, TpmFloorPolicy::Disabled) {
        tis.probe()
    } else {
        None
    };
    let tpm = match probed {
        Some(id) if !tis.is_crb() => {
            fstart_log::info!(
                "{}: TPM {:#x}:{:#x} rev {}",
                label,
                id.vendor,
                id.device,
                id.revision,
            );
            Some(&mut tis)
        }
        _ => None,
    };

    let policy = RoPolicy {
        flash_capacity: AB_RO_FLASH_OFFSET,
        provisioned: true,
        tpm: ab_cfg.tpm_floor,
        rollback_nv_index: ROLLBACK_NV_INDEX,
        stage_role: fstart_ffs::root::BootstrapRole::Mainstage,
        stage_window: MemoryWindow {
            start: rw_image_base,
            size: AB_RW_IMAGE_SIZE,
        },
    };
    let codec = const { fstart_stage::boot::codec(crate::compression::PAYLOAD) };
    let (scratch_base, scratch_size) = scratch_range;
    let mut load = |slice: &SliceBootMedia<'_, MemoryMapped>,
                    descriptor: &BootstrapDescriptor,
                    memory: &MemoryPolicy<'_>| {
        // SAFETY:
        // - `memory` covers exclusively the SoC's RW stage DRAM window
        //   (`early_base + 0xc8_0000..early_base + 0xf8_0000`).
        // - `scratch_range` lies inside the SoC's 16 MiB write-back early DRAM
        //   window and is compile-time asserted disjoint from RO's data/heap/
        //   stack, APOB, handoff, RW, and RO.
        unsafe {
            let scratch =
                core::slice::from_raw_parts_mut(scratch_base as *mut u8, scratch_size as usize);
            fstart_stage::boot::load_bootstrap_with_scratch(
                slice,
                descriptor,
                memory,
                scratch,
                codec,
                &Measurement::NONE,
            )
        }
    };
    let Ok(boot) = ro::run(
        label,
        layout,
        &trust,
        &policy,
        &mut state_flash,
        &rom_media,
        tpm,
        &mut load,
    ) else {
        halt();
    };

    let elapsed_us = timer.timestamp_us().saturating_sub(t_start);
    fstart_log::info!(
        "{}: verified + loaded slot {} (fw={} sec={} floor={} trial={} sync={}) in {} ms ({} us, WP={} @ {:#x})",
        label,
        boot.slot.name(),
        boot.root.root().fw_version,
        boot.root.root().security_version,
        boot.effective_floor,
        u8::from(boot.trial_active),
        u8::from(boot.sync_pending),
        elapsed_us / 1000,
        elapsed_us,
        u8::from(wp_enabled),
        rom_window_base,
    );

    if wp_enabled {
        // SAFETY: BSP-only, before RW takes over and before AP startup.
        if unsafe {
            fstart_arch::x86::mtrr::set_rom_window_wp(rom_window_base, LOWER_HALF_SIZE, false)
        }
        .is_err()
        {
            fstart_log::warn!(
                "{}: unable to clear temporary WP MTRR at {:#x}",
                label,
                rom_window_base,
            );
        }
    }
    // SAFETY: ring 0, caches enabled in RAM.
    unsafe { fstart_arch::x86::writeback_invalidate_caches() };

    let mut handoff = boot.handoff(layout, trust_bytes, elapsed_us);
    let tail = AmdTail {
        rom_page,
        rom3_mode,
        reserved: [0; 2],
        flash_size: U32::new(flash_size),
        bsp_bist: U32::new(entry::bsp_bist()),
        ap_route_addr: U64::new(entry::ap_route_addr()),
        rom_window_base: U64::new(rom_window_base),
    };
    if !handoff.set_tail(&tail) {
        fstart_log::error!("{}: AmdTail exceeds ActiveSlotHandoff capacity", label);
        halt();
    }
    // SAFETY: `handoff_addr` (`early_base + AB_HANDOFF_OFFSET`) is a dedicated
    // 4 KiB page inside the 16 MiB early DRAM window, disjoint from RO, RW, and APOB.
    unsafe { handoff.write_to_addr(handoff_addr) };

    fstart_log::info!(
        "{}: jumping to RW stage at {:#x} (slot offset {:#x}, size {:#x})",
        label,
        boot.stage.entry(),
        boot.extent.offset,
        boot.extent.size,
    );
    fstart_log::flush();
    fstart_arch::x86::boot::jump_to(boot.stage.entry())
}
