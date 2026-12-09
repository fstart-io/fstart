// SPDX-License-Identifier: MIT OR Apache-2.0
//! Generic Intel XIP RO stage: switches to CAR-resident page tables at entry
//! (activating the stack guard page and keeping journal writes off flash page
//! walks), verifies `SLOT_STATE` + TPM2 floor + RW `Root`/`Romstage` digest,
//! aliases the selected slot's `romstage` at [`super::XIP_ALIAS_VADDR`],
//! writes [`ActiveSlotHandoff`] + [`IntelTail`] into CAR, enables `CR0.WP`,
//! and enters `_start_romstage` with the handoff pointer in `%rdi`.

use super::{
    CAR_PREFIX_HANDOFF_SIZE, CAR_PREFIX_TABLES_SIZE, IntelTail, XIP_ALIAS_VADDR, rom_phys_addr,
};
use crate::{IntelBoard, IntelChipsetConfig, IntelEarlyPlatform, IntelPlatform};
use fstart_arch::x86::boot::paging::{
    CarProtection, XipAliasTables, enable_wp_and_jump, init_ro_car_tables, load_cr3, map_xip_alias,
    read_cr3,
};
use fstart_core::ffs::trust::{TRUST_SIZE, TrustBlock};
use fstart_core::services::{BootMedia, ConsoleDevice};
use fstart_driver_intel::southbridge::spi::{FlashExtent, HwseqCarFlash};
use fstart_driver_intel::{IntelNorthbridgeDriver, IntelSouthbridgeDriver};
use fstart_ffs::root::{BootstrapDescriptor, BootstrapRole};
use fstart_log::StaticConsole;
use fstart_stage::boot::{LoadError, MemoryWindow};
use fstart_stage::root::SliceBootMedia;
use fstart_stage::slot::ro::{RoPolicy, run as run_slot_selector, verify_stage_digest};
use zerocopy::byteorder::{U32, U64};

type Nb<B> = <<B as crate::IntelBoardFacts>::Platform as IntelEarlyPlatform>::Northbridge;
type Sb<B> = <<B as crate::IntelBoardFacts>::Platform as IntelEarlyPlatform>::Southbridge;

/// Maximum XIP `romstage` window mapped by one 2 MiB `XipAliasTables` page table.
const ROMSTAGE_WINDOW_SIZE: u64 = 2 * 1024 * 1024;

/// Validate and hash an uncompressed, 4 KiB-aligned XIP `romstage` descriptor
/// before RO builds the executable XIP alias mapping.
fn verify_xip_romstage<M: BootMedia + ?Sized>(
    media: &SliceBootMedia<'_, M>,
    desc: &BootstrapDescriptor,
) -> Result<BootstrapDescriptor, LoadError> {
    if desc.compression != fstart_core::Compression::None
        || desc.loaded_size != desc.stored_size
        || !desc.offset.is_multiple_of(4096)
        || !desc.stored_size.is_multiple_of(4096)
        || desc.load_addr != XIP_ALIAS_VADDR
        || desc.stored_size > ROMSTAGE_WINDOW_SIZE
    {
        return Err(LoadError::Bounds);
    }
    verify_stage_digest(media, desc)?;
    Ok(*desc)
}

/// Run the generic Intel XIP RO selector stage for board `B` and jump to the
/// selected RW slot's `romstage` at [`XIP_ALIAS_VADDR`].
pub fn run<B: IntelBoard, C: ConsoleDevice + 'static>(
    slot: &'static StaticConsole<C>,
    config: C::Config,
) -> ! {
    run_with_early::<B, C>(slot, config, || {})
}

/// Like [`run`], but executes `early` after chipset pre-console init and
/// before initializing the board's serial console (e.g. Super I/O UART setup).
pub fn run_with_early<B: IntelBoard, C: ConsoleDevice + 'static>(
    slot: &'static StaticConsole<C>,
    config: C::Config,
    early: impl FnOnce(),
) -> ! {
    const {
        assert!(
            Sb::<B>::SUPPORTS_AB_SPI,
            "Intel A/B RO requires a southbridge with deferred SPI lockdown"
        );
    }
    let Err(msg) = run_inner::<B, C>(slot, config, early);
    fstart_log::error!("{} ab-ro: {}", B::Platform::NAME, msg);
    fstart_arch::x86::boot::halt()
}

/// Initialize the northbridge, southbridge RO decodes, board early hook, and
/// serial console in a separate stack frame so large chipset driver structs
/// (`IntelSkylake`, `IntelSunrisePoint`) are released before Ed25519/SHA-256
/// slot verification runs.
#[inline(never)]
fn init_early_hardware<B: IntelBoard, C: ConsoleDevice + 'static>(
    slot: &'static StaticConsole<C>,
    config: C::Config,
    early: impl FnOnce(),
) -> Result<crate::layout::IntelBootLayout<'static>, &'static str> {
    let mut northbridge =
        Nb::<B>::new_from_config(B::CONFIG.northbridge()).map_err(|_| "northbridge init failed")?;
    let mut southbridge =
        Sb::<B>::new_from_config(B::CONFIG.southbridge()).map_err(|_| "southbridge init failed")?;
    let geometry = crate::layout::IntelBootLayout::current(0).map_err(|_| "invalid boot layout")?;
    northbridge
        .pre_console_init()
        .map_err(|_| "northbridge pre_console_init failed")?;
    southbridge
        .ro_pre_console_init()
        .map_err(|_| "southbridge ro_pre_console_init failed")?;
    early();
    if let Ok(mut console) = C::new(config)
        && console.init().is_ok()
    {
        slot.install(console);
    }
    Ok(geometry)
}

fn run_inner<B: IntelBoard, C: ConsoleDevice + 'static>(
    slot: &'static StaticConsole<C>,
    config: C::Config,
    early: impl FnOnce(),
) -> Result<core::convert::Infallible, &'static str> {
    fstart_stage::anchor::initial_stage();
    let geometry = init_early_hardware::<B, C>(slot, config, early)?;
    let platform = B::Platform::NAME;
    fstart_log::info!("{} ab-ro: entered", platform);

    // Switch CR3 to CAR-resident page tables at RO entry so RO's own stack is
    // guarded by the not-present guard page and journal writes never trigger
    // page-table walks against the busy SPI flash chip.
    let restore_cr3 = read_cr3();
    let car_base = B::Platform::CAR_BASE;
    let tables_addr = car_base;
    let handoff_addr = car_base + CAR_PREFIX_TABLES_SIZE;
    let guard_page = handoff_addr + CAR_PREFIX_HANDOFF_SIZE;
    // SAFETY: `CAR_BASE .. CAR_BASE + CAR_RESERVED_PREFIX` is excluded from RO's
    // writable CAR by `resolved_intel_ab_ro` and reserved for alias tables + handoff.
    let tables = unsafe { XipAliasTables::init_zero(tables_addr as *mut XipAliasTables) };
    let car_prot = CarProtection {
        ro_base: tables_addr,
        ro_size: CAR_PREFIX_TABLES_SIZE + CAR_PREFIX_HANDOFF_SIZE,
        guard_page,
    };
    let alias_cr3 = unsafe { init_ro_car_tables(tables, restore_cr3, Some(car_prot)) }
        .map_err(|_| "failed to build CAR page tables")?;
    load_cr3(alias_cr3);

    // Cache the BIOS window write-protect for fast SHA-256 verification in CAR.
    if let Ok((base, size)) = geometry.firmware() {
        // SAFETY: BSP-only in CAR; window is the linked BIOS mapping.
        let _ = unsafe { fstart_arch::x86::mtrr::cache_car_bios_window(base, size as u64) };
    }

    let update = B::FACTS
        .resolve_update::<B>()
        .ok_or("BIOS flash region cannot fit Intel XIP RO/A/B slot layout")?;
    let (layout, ro) = B::FACTS
        .ab_layout_for::<B::Platform>()
        .ok_or("invalid BIOS A/B layout")?;
    let (s0, s1) = layout.state_sectors();
    let journal_end = s0.max(s1) + fstart_ffs::slot_state::SECTOR_SIZE as u32;
    let journal_base = s0.min(s1);

    let mut trust_bytes = [0u8; TRUST_SIZE];
    // SAFETY: linked immutable RO trust block inside this RO image.
    for (dst, src) in trust_bytes
        .iter_mut()
        .zip(fstart_stage::fstart_trust_bytes().iter())
    {
        *dst = unsafe { fstart_core::mmio::read8(src) };
    }
    let trust = TrustBlock::parse(&trust_bytes)
        .filter(|t| t.key_count.get() > 0)
        .ok_or("invalid RO TrustBlock")?;

    let flash_size = B::FACTS.flash_size;
    let journal_extent = FlashExtent {
        offset: journal_base,
        size: journal_end - journal_base,
        chip_size: flash_size,
    };
    // SAFETY: ECAM + SPIBAR mapped by pre_console_init; journal extent is disjoint from RO.
    let mut raw_flash = unsafe { HwseqCarFlash::new(journal_extent) }
        .map_err(|_| "SPIBAR hardware sequencing unavailable")?;
    let write_locked = portable_atomic::AtomicBool::new(false);
    let mut flash = fstart_stage::slot::rw::GuardedFlash::with_base(
        &mut raw_flash,
        journal_base,
        &write_locked,
    );
    // Full top-aligned flash mapping (absolute SPI offset 0 = 4 GiB - flash_size).
    // SAFETY: SPI flash is memory-mapped at the top of 4 GiB.
    let media = unsafe {
        fstart_core::services::boot_media::MemoryMapped::from_raw_addr(
            rom_phys_addr(flash_size, 0),
            flash_size as usize,
        )
    };

    let mut tpm = if update.tpm.enabled() {
        // SAFETY: standard x86 TIS locality 0 MMIO window (`0xfed4_0000`).
        let tis = unsafe {
            fstart_driver_tpm::tis::Tis::new(fstart_driver_tpm::tis::BASE, fstart_arch::x86::Udelay)
        };
        if tis.is_crb() {
            None
        } else if tis
            .probe()
            .is_some_and(|id| id.family == fstart_driver_tpm::Family::Tpm20)
        {
            Some(tis)
        } else {
            None
        }
    } else {
        None
    };

    let ro_policy = RoPolicy {
        flash_capacity: ro.offset,
        provisioned: update.provisioned,
        tpm: update.tpm,
        rollback_nv_index: update.rollback_nv_index,
        stage_role: BootstrapRole::Romstage,
        stage_window: MemoryWindow {
            start: XIP_ALIAS_VADDR,
            size: ROMSTAGE_WINDOW_SIZE,
        },
    };

    let t0 = fstart_timestamp::now();
    let boot = run_slot_selector(
        platform,
        layout,
        &trust,
        &ro_policy,
        &mut flash,
        &media,
        tpm.as_mut(),
        &mut |slice, desc, _policy| verify_xip_romstage(slice, desc),
    )
    .map_err(|_| "slot selection failed")?;
    let ro_verify_us = fstart_timestamp::now().saturating_sub(t0);

    let slot_phys_base = rom_phys_addr(flash_size, boot.extent.offset);
    let romstage_phys = slot_phys_base + boot.stage.offset;
    let romstage_size = boot.stage.stored_size;

    let mut handoff = boot.handoff(layout, trust_bytes, ro_verify_us);
    let tail = IntelTail {
        restore_cr3: U64::new(restore_cr3),
        flash_size: U32::new(flash_size),
        ro_offset: U32::new(ro.offset),
        ro_size: U32::new(ro.size),
        _reserved: [0; 44],
    };
    if !handoff.set_tail(&tail) {
        return Err("failed to encode IntelTail in handoff");
    }

    // SAFETY: `handoff_addr` is the reserved 4 KiB CAR handoff page (`CR0.WP == 0`
    // here; `enable_wp_and_jump` latches `CR0.WP == 1` before entering romstage).
    unsafe { handoff.write_to_addr(handoff_addr) };
    map_xip_alias(tables, XIP_ALIAS_VADDR, romstage_phys, romstage_size)
        .map_err(|_| "failed to map XIP romstage alias")?;

    let entry = XIP_ALIAS_VADDR + boot.stage.entry_offset;
    fstart_log::info!(
        "{} ab-ro: jumping to slot {} romstage (phys={:#x} vaddr={:#x} size={:#x})",
        platform,
        boot.slot.name(),
        romstage_phys,
        entry,
        romstage_size,
    );
    fstart_log::flush();
    // SAFETY: CAR page tables map RO, CAR, and `[XIP_ALIAS_VADDR .. +romstage_size)`;
    // `enable_wp_and_jump` latches CR0.WP, flushes TLB, passes `handoff_addr` in
    // `%rdi`, and enters `_start_romstage`.
    unsafe { enable_wp_and_jump(entry, handoff_addr) }
}
