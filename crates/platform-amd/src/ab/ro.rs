// SPDX-License-Identifier: MIT OR Apache-2.0
//! AMD RO/A/B immutable RO selector stage (PSP BIOS directory entry `0x62`).
//!
//! Runs in PSP-copied DRAM at `0x75f8_0000..0x7600_0000` (entered via
//! `amd_psp_reset.S`):
//! 1. Brings up ECAM, early FCH SPI100 speedups (`fch::spi::reset` on SP3;
//!    SPI100 prefetch check on Siena), board LPC/eSPI console, and an early
//!    Write-Protected (WP) MTRR over the lower 16 MiB flash read window.
//! 2. Reads the build-patched [`TrustBlock`] (and on SP3, the build-patched
//!    [`FlashAnchor`] for total SPI flash size).
//! 3. Probes an optional discrete FIFO TPM 2.0 (`Board::DISCRETE_TPM`) and
//!    runs the shared RO flow ([`fstart_stage::slot::ro::run`]): rollback
//!    floor (NV index `0x0146_5301`), slot selection against `SLOT_STATE`
//!    (accessed strictly via an 8 KiB bounded SPI100 `Flash<Tsc>`) over the
//!    WP-cached lower 16 MiB ROM window, and loading of the authenticated RW
//!    stage into fixed DRAM (`0x75c8_0000..0x75f8_0000`) through a disjoint
//!    scratch window, falling back to the journal's peer slot if the stage
//!    fails verification.
//! 5. Logs verification + load latency, tears down the temporary WP MTRR and
//!    flushes caches (`WBINVD`), writes [`AmdAbHandoff`] at `0x75af_0000`, and
//!    jumps directly to RW `_start_ram` (`0x75c8_0000`) in 64-bit long mode.

use super::handoff::{
    AmdAbHandoff, HANDOFF_MAGIC, HANDOFF_VERSION, ROM3_ABSENT, ROM3_LINEAR, ROM3_PAGED,
};
use super::{
    AB_HANDOFF_OFFSET, AB_RO_FLASH_OFFSET, AB_RW_IMAGE_OFFSET, AB_RW_IMAGE_SIZE,
    AB_RW_SCRATCH_BASE, AB_RW_SCRATCH_SIZE, SIENA_AB_SLOT_A_OFFSET, SIENA_AB_SLOT_B_OFFSET,
    SIENA_AB_SLOT_SIZE, SIENA_AB_STATE_SECTOR_0, SIENA_AB_STATE_SECTOR_1, SP3_AB_SLOT_A_OFFSET,
    SP3_AB_SLOT_B_OFFSET, SP3_AB_SLOT_SIZE, SP3_AB_STATE_SECTOR_0, SP3_AB_STATE_SECTOR_1,
    ZEPPELIN_AB_RW_SCRATCH_BASE, ZEPPELIN_AB_RW_SCRATCH_SIZE, ZEPPELIN_AB_SLOT_A_OFFSET,
    ZEPPELIN_AB_SLOT_B_OFFSET, ZEPPELIN_AB_SLOT_SIZE, ZEPPELIN_AB_STATE_SECTOR_0,
    ZEPPELIN_AB_STATE_SECTOR_1, ZEPPELIN_EARLY_BASE, lower_half_probe,
};
use crate::board::{AbTpmFloorPolicy, Board};
use crate::sp3::entry;
use crate::sp3::layout::EARLY_REGION;
use crate::sp3::silicon::{self, Generation, hw};
use fstart_amdfw_format::anchor::FlashAnchor;
use fstart_core::ffs::trust::{TRUST_SIZE, TrustBlock};
use fstart_core::services::boot_media::MemoryMapped;
use fstart_core::services::{FlashRegion, ServiceError, Timer};
use fstart_driver_amd::ccx::tsc::Tsc;
use fstart_driver_amd::fch::rom3::{self, FlashMap, Rom3};
use fstart_driver_amd::fch::spi::LockState;
use fstart_driver_amd::fch::spi::flash::{Extent, Flash};
use fstart_driver_amd::fch::{self, FchHw};
use fstart_driver_tpm::tis::{self, Tis};
use fstart_driver_tpm::tpm20::ROLLBACK_NV_INDEX;
use fstart_driver_uart::ns16550::{Ns16550, Ns16550Config};
use fstart_ffs::root::BootstrapDescriptor;
use fstart_ffs::slot_state::{SlotExtent, SlotLayout};
use fstart_stage::boot::{Measurement, MemoryPolicy, MemoryWindow};
use fstart_stage::root::SliceBootMedia;
use fstart_stage::slot::ro::{self, RoPolicy, TpmFloorPolicy};
use tock_registers::interfaces::{ReadWriteable, Readable};
use zerocopy::IntoBytes;
use zerocopy::byteorder::{U32, U64};

/// Flash anchor patch site filled by `halved_flash::patch_reset_image_with_trust`
/// on SP3 so RO knows the total SPI part size (16 MiB vs 32 MiB). Unused on
/// Siena and Zeppelin (fixed 16 MiB window).
#[repr(transparent)]
struct AnchorSite(core::cell::UnsafeCell<FlashAnchor>);

// SAFETY: patched offline by the image builder; RO only reads it via volatile MMIO.
unsafe impl Sync for AnchorSite {}

#[used]
static RO_FLASH_ANCHOR: AnchorSite =
    AnchorSite(core::cell::UnsafeCell::new(FlashAnchor::placeholder()));

/// Physical memory read byte-wise (identity-mapped by RO's page tables).
fn read_phys(address: u64, buf: &mut [u8]) {
    for (b, a) in buf.iter_mut().zip(address..) {
        // SAFETY: identity-mapped flash window or RO's own build-patched anchor.
        *b = unsafe { fstart_core::mmio::read8(a as *const u8) };
    }
}

/// Log the FCH SPI100/LPC lock registers captured at RO entry so warm-reset
/// (`CF9 0x06`) vs cold-reset (`CF9 0x0E`) latch clearing can be verified on
/// hardware.
fn log_spi_lock_state(label: &str, state: LockState) {
    fstart_log::info!(
        "{}: entry SPI locks: RomProtect=[{:#x}, {:#x}, {:#x}, {:#x}] AltSPICS={:#x} SPIx00={:#x} Restrict=[{:#x}, {:#x}]",
        label,
        state.rom_protect[0],
        state.rom_protect[1],
        state.rom_protect[2],
        state.rom_protect[3],
        state.alt_spi_cs,
        state.cntrl0,
        state.restricted_cmd,
        state.restricted_cmd2,
    );
}

/// Adapter translating absolute flash offsets inside `[base, base + size)` to
/// `0..size` offsets on a strictly bounded SPI100 [`Flash`] covering only the
/// `SLOT_STATE` sectors.
///
/// This guarantees RO's SPI100 driver can never erase or program any flash
/// sector outside the two 4 KiB `SLOT_STATE` sectors while allowing
/// `fstart_ffs::slot_state` helpers to address the journal by absolute offset.
struct BoundedStateFlash {
    inner: Flash<Tsc>,
    base: u32,
}

impl BoundedStateFlash {
    fn rel(&self, offset: u32) -> Result<u32, ServiceError> {
        offset
            .checked_sub(self.base)
            .ok_or(ServiceError::InvalidParam)
    }
}

impl FlashRegion for BoundedStateFlash {
    fn read(&mut self, offset: u32, buf: &mut [u8]) -> Result<(), ServiceError> {
        let rel = self.rel(offset)?;
        self.inner.read(rel, buf)
    }

    fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), ServiceError> {
        let rel = self.rel(offset)?;
        self.inner.program(rel, data)
    }

    fn erase(&mut self, offset: u32, length: u32) -> Result<(), ServiceError> {
        let rel = self.rel(offset)?;
        self.inner.erase(rel, length)
    }
}

fn halt() -> ! {
    fstart_log::flush();
    fstart_arch::x86::boot::halt()
}

/// Shared RO selector core for SP3, Siena, and Zeppelin once early FCH/SPI/
/// console and the lower 16 MiB flash window are established: caching and SPI
/// transport here, the RO flow in [`fstart_stage::slot::ro`].
#[allow(clippy::too_many_arguments)]
fn select_and_boot_rw<B: Board>(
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

    // Read build-patched TrustBlock from RO image via volatile byte reads.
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

    // Bind SPI100 Flash strictly to the two 4 KiB SLOT_STATE sectors and probe
    // command-engine addressing against a lower-half-only region (never RO,
    // which is duplicated verbatim in the upper 16 MiB half on 32 MiB parts).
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
    let mut state_flash = BoundedStateFlash {
        inner: raw_state_flash,
        base: s0,
    };
    // SAFETY: lower 16 MiB ROM window is identity-mapped read-only flash;
    // normal loads benefit from the temporary WP MTRR.
    let rom_media =
        unsafe { MemoryMapped::from_raw_addr(rom_window_base, LOWER_HALF_SIZE as usize) };

    let tpm_policy = match ab_cfg.tpm_floor {
        AbTpmFloorPolicy::Disabled => TpmFloorPolicy::Disabled,
        AbTpmFloorPolicy::OptionalHeader {
            provision,
            halt_on_removal,
        } => TpmFloorPolicy::OptionalHeader {
            provision,
            halt_on_removal,
        },
        AbTpmFloorPolicy::Required { provision } => TpmFloorPolicy::Required { provision },
    };

    // Optional discrete FIFO TPM 2.0 (skipped entirely when TPM floor is Disabled).
    // SAFETY: FCH decodes 0xfed4_0000 to LPC/eSPI TPM when fitted.
    let mut tis = unsafe { Tis::new(tis::BASE, fstart_arch::x86::Udelay) };
    let probed = if B::DISCRETE_TPM && !matches!(tpm_policy, TpmFloorPolicy::Disabled) {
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
        tpm: tpm_policy,
        rollback_nv_index: ROLLBACK_NV_INDEX,
        stage_window: MemoryWindow {
            start: rw_image_base,
            size: AB_RW_IMAGE_SIZE,
        },
        stage_role: fstart_ffs::root::BootstrapRole::Mainstage,
        require_uncompressed: false,
    };
    let codec = const { fstart_stage::boot::codec(crate::compression::PAYLOAD) };
    let (scratch_base, scratch_size) = scratch_range;
    let mut load = |slice: &SliceBootMedia<'_, MemoryMapped>,
                    descriptor: &BootstrapDescriptor,
                    memory: &MemoryPolicy<'_>| {
        // SAFETY:
        // - `memory` covers exclusively the SoC's RW stage DRAM window
        //   (`early_base + 0xc8_0000..early_base + 0xf8_0000`), disjoint from
        //   RO's page tables, scratch RAM, handoff page (`+0xaf_0000`), Siena's
        //   APOB (`0x7590_0000`), and RO's own image (`+0xf8_0000..+0x100_0000`).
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

    // Tear down temporary WP MTRR and flush caches before jumping to RW so no
    // stale flash cache lines survive across future SPI writes or MTRR rebuild.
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

    let handoff = AmdAbHandoff {
        magic: HANDOFF_MAGIC,
        version: U32::new(HANDOFF_VERSION),
        tpm_present: u8::from(boot.tpm_present),
        rom_page,
        rom3_mode,
        reserved: [0; 5],
        flash_size: U32::new(flash_size),
        bsp_bist: U32::new(entry::bsp_bist()),
        ap_route_addr: U64::new(entry::ap_route_addr()),
        rom_window_base: U64::new(rom_window_base),
        tpm_floor: U64::new(boot.tpm_floor),
        ro_verify_us: U64::new(elapsed_us),
        slot: boot.handoff(layout),
        trust_bytes,
    };
    // SAFETY: `handoff_addr` (`early_base + 0xaf_0000`) is a dedicated 4 KiB
    // page inside the 16 MiB early DRAM window, disjoint from RO, RW, and APOB.
    unsafe {
        core::ptr::copy_nonoverlapping(
            handoff.as_bytes().as_ptr(),
            handoff_addr as *mut u8,
            core::mem::size_of::<AmdAbHandoff>(),
        );
    }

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

/// Execute the SP3 (Rome/Milan/Naples) RO selector stage and jump to the
/// authenticated RW stage.
pub fn run_sp3_ro<B: Board, E>(
    early_init: fn(&hw::PrimaryFch) -> Result<(), E>,
    console_cfg: Ns16550Config,
) -> ! {
    hw::post(0x01);
    let signature = fstart_arch::x86::cpuid(1).0;
    let ext_ebx = fstart_arch::x86::cpuid(0x8000_0001).1;
    let Ok(identity) = silicon::identify(signature, ext_ebx) else {
        hw::post(0x13);
        fstart_arch::x86::boot::halt();
    };
    let generation = Generation::of(identity.silicon());
    let _pci_root = hw::enable_ecam(generation);
    let timer = hw::tsc();
    let fch = hw::primary_fch(timer);

    // Early FCH setup: ACPI MMIO + LPC decodes + SPI100 speedup (FastRead +
    // HostBurstEn + 22 MHz) BEFORE verifying RW flash. These calls are
    // idempotent: the SP3 RW stage re-runs its standard FCH reset sequence
    // after handoff without disturbing DRAM or SPI flash contents.
    fch::tasks::reset::prelim(&fch, generation.silicon());
    fch::lpc::reset(&fch, generation.silicon());
    let entry_locks = fch::spi::lock_state(&fch);
    fch::spi::reset(&fch, generation.silicon(), &fch::spi::SpiPolicy::default());

    if early_init(&fch).is_err() {
        hw::post(0x02);
        fstart_arch::x86::boot::halt();
    }
    let Ok(mut console) = Ns16550::new(console_cfg) else {
        fstart_arch::x86::boot::halt();
    };
    if console.init().is_err() {
        fstart_arch::x86::boot::halt();
    }
    static CONSOLE: fstart_log::StaticConsole<Ns16550> = fstart_log::StaticConsole::new();
    let _ = CONSOLE.install(console);
    fstart_log::info!(
        "sp3-ab ro: {} ({:#x}, TSC {} MHz, SPI100 FastRead+Burst enabled)",
        identity.revision.name(),
        identity.signature,
        timer.mhz(),
    );
    log_spi_lock_state("sp3-ab ro", entry_locks);

    // Read build-patched FlashAnchor to get the SPI part size (16 or 32 MiB).
    // Fail closed if unpatched or corrupt instead of guessing 16 MiB.
    let mut anchor_bytes = [0u8; core::mem::size_of::<FlashAnchor>()];
    read_phys(RO_FLASH_ANCHOR.0.get() as u64, &mut anchor_bytes);
    let Some(anchor) = FlashAnchor::parse(&anchor_bytes) else {
        fstart_log::error!("sp3-ab ro: missing or invalid FlashAnchor");
        halt();
    };
    let flash_size = anchor.flash_size.get();

    // Resolve the lower 16 MiB flash window (ROM2 if booted from lower half,
    // else probe ROM3 above 4 GiB). Probe happens while ROM windows are UC.
    let page = rom3::rom_page(&fch);
    if page != 0 {
        fstart_log::error!(
            "sp3-ab ro: booted from ROM2 page {} (upper half); halting until upper-half SPI lockdown is supported",
            page,
        );
        halt();
    }
    let rom2 = FlashMap::rom2(page, flash_size);
    let map = if rom2.address(0, 0x100_0000).is_some() {
        rom2
    } else {
        FlashMap::probe(page, flash_size, read_phys)
    };
    let Some(rom_window_base) = map.address(0, 0x100_0000) else {
        fstart_log::error!(
            "sp3-ab ro: lower 16 MiB flash window unreachable (page {})",
            page
        );
        halt();
    };
    let rom3_mode = match map.rom3 {
        Rom3::Absent => ROM3_ABSENT,
        Rom3::Linear => ROM3_LINEAR,
        Rom3::Paged => ROM3_PAGED,
    };
    fstart_log::info!(
        "sp3-ab ro: flash {:#x} bytes, ROM2 page {}, lower-half window {:#x}",
        flash_size,
        page,
        rom_window_base,
    );

    let layout = SlotLayout::RoAB {
        state_sector_0: SP3_AB_STATE_SECTOR_0,
        state_sector_1: SP3_AB_STATE_SECTOR_1,
        slot_a: SlotExtent {
            offset: SP3_AB_SLOT_A_OFFSET,
            size: SP3_AB_SLOT_SIZE,
        },
        slot_b: SlotExtent {
            offset: SP3_AB_SLOT_B_OFFSET,
            size: SP3_AB_SLOT_SIZE,
        },
    };
    select_and_boot_rw::<B>(
        "sp3-ab ro",
        timer,
        layout,
        flash_size,
        rom_window_base,
        page,
        rom3_mode,
        EARLY_REGION.base,
        (AB_RW_SCRATCH_BASE, AB_RW_SCRATCH_SIZE),
    )
}

/// Execute the Siena (SP6 / RS) RO selector stage and jump to the
/// authenticated RW stage.
pub fn run_siena_ro<B: Board>(early_init: fn(&fch::Native<Tsc>), console_cfg: Ns16550Config) -> ! {
    use fstart_arch::x86::cpu::msr::NativeMsr;
    use fstart_driver_amd::ccx;
    use fstart_driver_amd::window::Window;

    fch::post_native(0x01);
    // SAFETY: BSP only, single-threaded cold boot.
    let msr = unsafe { NativeMsr::new() };
    ccx::msr::enable_ecam(&msr, crate::rs::ECAM_BASE, crate::rs::ECAM_BUSES);
    fstart_pci::ecam::init(crate::rs::ECAM_BASE as usize);
    // SAFETY: exclusive FCH programming before the console.
    unsafe { fch::acpimmio::enable_acpimmio() };
    let timer = Tsc::measured(&msr).unwrap_or_else(|| Tsc::native(&msr));
    // SAFETY: BSP only, cold boot; ACPI MMIO and ECAM are decoded.
    let fch = unsafe { fch::Native::new(Tsc::native(&msr)) };
    fch::songshan::take_over(&fch);

    // Ensure SPI100 host burst prefetch is enabled on Siena before hashing RW.
    let spi_decoded = fch
        .lpc()
        .at(fch::lpc::SPI_BASE_ADDRESS)
        .read(fch::lpc::SpiBase::BASE)
        == fch::SPI_BASE >> 8;
    let entry_locks = if spi_decoded {
        let locks = fch::spi::lock_state(&fch);
        fch.mmio()
            .at(fch::spi::SPI100_HOST_PREFETCH)
            .modify(fch::spi::Spi100HostPrefetch::HOST_BURST_EN::SET);
        Some(locks)
    } else {
        None
    };

    early_init(&fch);
    let Ok(mut console) = Ns16550::new(console_cfg) else {
        fstart_arch::x86::boot::halt();
    };
    if console.init().is_err() {
        fstart_arch::x86::boot::halt();
    }
    static CONSOLE: fstart_log::StaticConsole<Ns16550> = fstart_log::StaticConsole::new();
    let _ = CONSOLE.install(console);
    fstart_log::info!(
        "siena-ab ro: entered (TSC {} MHz, SPI100={})",
        timer.mhz(),
        u8::from(spi_decoded),
    );
    let Some(entry_locks) = entry_locks else {
        fstart_log::error!("siena-ab ro: SPI100 not decoded at {:#x}", fch::SPI_BASE);
        halt();
    };
    log_spi_lock_state("siena-ab ro", entry_locks);

    let layout = SlotLayout::RoAB {
        state_sector_0: SIENA_AB_STATE_SECTOR_0,
        state_sector_1: SIENA_AB_STATE_SECTOR_1,
        slot_a: SlotExtent {
            offset: SIENA_AB_SLOT_A_OFFSET,
            size: SIENA_AB_SLOT_SIZE,
        },
        slot_b: SlotExtent {
            offset: SIENA_AB_SLOT_B_OFFSET,
            size: SIENA_AB_SLOT_SIZE,
        },
    };
    select_and_boot_rw::<B>(
        "siena-ab ro",
        timer,
        layout,
        0x100_0000,
        fstart_amdfw_format::ROM2_BASE,
        0,
        ROM3_ABSENT,
        EARLY_REGION.base,
        (AB_RW_SCRATCH_BASE, AB_RW_SCRATCH_SIZE),
    )
}

/// Execute the Zeppelin (EPYC Embedded 3000 / SP4r2) RO selector stage and
/// jump to the authenticated RW stage.
pub fn run_zeppelin_ro<B: Board>(
    early_init: fn(&fch::Native<Tsc>),
    console_cfg: Ns16550Config,
) -> ! {
    use fstart_arch::x86::cpu::msr::NativeMsr;
    use fstart_driver_amd::ccx;
    use fstart_driver_amd::window::Window;

    fch::post_native(0x01);
    // SAFETY: BSP only, single-threaded cold boot.
    let msr = unsafe { NativeMsr::new() };
    ccx::msr::enable_ecam(&msr, crate::zeppelin::ECAM, crate::zeppelin::ECAM_BUSES);
    fstart_pci::ecam::init(crate::zeppelin::ECAM as usize);
    // SAFETY: exclusive FCH programming before the console.
    unsafe { fch::acpimmio::enable_acpimmio() };
    let timer = Tsc::measured(&msr).unwrap_or_else(|| Tsc::native(&msr));
    // SAFETY: BSP only, cold boot; ACPI MMIO and ECAM are decoded.
    let fch = unsafe { fch::Native::new(Tsc::native(&msr)) };
    let pre_init_ok = fch::taishan::pre_init(&fch, true).is_ok();

    let spi_decoded = fch
        .lpc()
        .at(fch::lpc::SPI_BASE_ADDRESS)
        .read(fch::lpc::SpiBase::BASE)
        == fch::SPI_BASE >> 8;
    let entry_locks = if spi_decoded {
        let locks = fch::spi::lock_state(&fch);
        fch.mmio()
            .at(fch::spi::SPI100_ENABLE_BYTE)
            .modify(fch::spi::Spi100EnableByte::ENABLE::SET);
        fch.mmio()
            .at(fch::spi::SPI100_HOST_PREFETCH)
            .modify(fch::spi::Spi100HostPrefetch::HOST_BURST_EN::SET);
        Some(locks)
    } else {
        None
    };

    early_init(&fch);
    let Ok(mut console) = Ns16550::new(console_cfg) else {
        fstart_arch::x86::boot::halt();
    };
    if console.init().is_err() {
        fstart_arch::x86::boot::halt();
    }
    static CONSOLE: fstart_log::StaticConsole<Ns16550> = fstart_log::StaticConsole::new();
    let _ = CONSOLE.install(console);
    fstart_log::info!(
        "zeppelin-ab ro: entered (TSC {} MHz, pre_init={} SPI100={})",
        timer.mhz(),
        u8::from(pre_init_ok),
        u8::from(spi_decoded),
    );
    if !pre_init_ok {
        fstart_log::error!("zeppelin-ab ro: FCH Taishan pre_init failed");
        halt();
    }
    let Some(entry_locks) = entry_locks else {
        fstart_log::error!("zeppelin-ab ro: SPI100 not decoded at {:#x}", fch::SPI_BASE);
        halt();
    };
    log_spi_lock_state("zeppelin-ab ro", entry_locks);

    let layout = SlotLayout::RoAB {
        state_sector_0: ZEPPELIN_AB_STATE_SECTOR_0,
        state_sector_1: ZEPPELIN_AB_STATE_SECTOR_1,
        slot_a: SlotExtent {
            offset: ZEPPELIN_AB_SLOT_A_OFFSET,
            size: ZEPPELIN_AB_SLOT_SIZE,
        },
        slot_b: SlotExtent {
            offset: ZEPPELIN_AB_SLOT_B_OFFSET,
            size: ZEPPELIN_AB_SLOT_SIZE,
        },
    };
    select_and_boot_rw::<B>(
        "zeppelin-ab ro",
        timer,
        layout,
        0x100_0000,
        fstart_amdfw_format::ROM2_BASE,
        0,
        ROM3_ABSENT,
        ZEPPELIN_EARLY_BASE,
        (ZEPPELIN_AB_RW_SCRATCH_BASE, ZEPPELIN_AB_RW_SCRATCH_SIZE),
    )
}
