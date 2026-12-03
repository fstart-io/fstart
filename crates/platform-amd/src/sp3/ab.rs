// SPDX-License-Identifier: MIT OR Apache-2.0
//! SP3 (Rome/Milan/Naples) RO/A/B flash/DRAM layout constants and RO entrypoint.

use crate::ab::{
    AB_NVRAM_OFFSET, AB_RO_DRAM_OFFSET, AB_RO_SIZE, AB_RW_IMAGE_OFFSET, AB_RW_IMAGE_SIZE,
};
use crate::layout::{Layout, Region};
use crate::sp3::layout::{EARLY_REGION, IMAGE_END, ROM3};
use fstart_ffs::slot_state::{SlotExtent, SlotLayout};

pub const STATE_SECTOR_0: u32 = 0x60_0000;
pub const STATE_SECTOR_1: u32 = 0x60_1000;
pub const SLOT_A_OFFSET: u32 = 0x64_0000;
pub const SLOT_SIZE: u32 = 0x48_0000;
pub const SLOT_B_OFFSET: u32 = SLOT_A_OFFSET + SLOT_SIZE;

pub const RO_DRAM_BASE: u64 = IMAGE_END - AB_RO_SIZE as u64;
pub const RW_IMAGE_BASE: u64 = EARLY_REGION.base + AB_RW_IMAGE_OFFSET;
pub const RW_SCRATCH_BASE: u64 = EARLY_REGION.base + 0x30_0000;
pub const RW_SCRATCH_SIZE: u64 = 0x50_0000;

/// SP3 RO/A/B slot layout inside the lower 16 MiB flash half.
pub const fn slot_layout() -> SlotLayout {
    SlotLayout::RoAB {
        state_sector_0: STATE_SECTOR_0,
        state_sector_1: STATE_SECTOR_1,
        slot_a: SlotExtent {
            offset: SLOT_A_OFFSET,
            size: SLOT_SIZE,
        },
        slot_b: SlotExtent {
            offset: SLOT_B_OFFSET,
            size: SLOT_SIZE,
        },
    }
}

/// SP3 RO selector stage layout: 512 KiB image at `0x75f8_0000..0x7600_0000`,
/// 256 PDPTs at `0x7500_0000`, small scratch BSS/heap/stack at `0x7520_0000..0x752c_0000`.
pub const RO_LAYOUT: Layout = Layout {
    early: Region::new(EARLY_REGION.base, IMAGE_END - EARLY_REGION.base),
    page_tables: EARLY_REGION.base,
    pdpts: 256,
    data: Region::new(0x7520_0000, 0x4_0000),
    heap: Region::new(0x7524_0000, 0x4_0000),
    stack: Region::new(0x7528_0000, 0x4_0000),
    store: None,
    image: Region::new(RO_DRAM_BASE, AB_RO_SIZE as u64),
    flash: ROM3,
    ffs: None,
}
.check();

const _: () = {
    assert!(STATE_SECTOR_0.is_multiple_of(0x1_0000));
    assert!(SLOT_B_OFFSET + SLOT_SIZE == AB_NVRAM_OFFSET);
    assert!(EARLY_REGION.base + AB_RO_DRAM_OFFSET == RO_DRAM_BASE);
    assert!(RW_IMAGE_BASE + AB_RW_IMAGE_SIZE == RO_DRAM_BASE);
};

#[cfg(all(feature = "ab-ro", target_os = "none"))]
mod ro_entry {
    use super::*;
    use crate::ab::ro::{halt, log_spi_lock_state, read_phys, select_and_boot_rw};
    use crate::ab::{ROM3_ABSENT, ROM3_LINEAR, ROM3_PAGED};
    use crate::board::Board;
    use crate::sp3::silicon::{self, Generation, hw};
    use fstart_amdfw_format::anchor::FlashAnchor;
    use fstart_driver_amd::fch;
    use fstart_driver_amd::fch::rom3::{self, FlashMap, Rom3};
    use fstart_driver_uart::ns16550::{Ns16550, Ns16550Config};

    #[repr(transparent)]
    struct RoAnchorSite(core::cell::UnsafeCell<FlashAnchor>);
    // SAFETY: build-patched once before flash; RO only reads it.
    unsafe impl Sync for RoAnchorSite {}

    #[used]
    static RO_FLASH_ANCHOR: RoAnchorSite =
        RoAnchorSite(core::cell::UnsafeCell::new(FlashAnchor::placeholder()));

    /// Execute the SP3 (Rome/Milan/Naples) RO selector stage and jump to RW.
    pub fn run_ro<B: Board, E>(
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

        let mut anchor_bytes = [0u8; core::mem::size_of::<FlashAnchor>()];
        read_phys(RO_FLASH_ANCHOR.0.get() as u64, &mut anchor_bytes);
        let Some(anchor) = FlashAnchor::parse(&anchor_bytes) else {
            fstart_log::error!("sp3-ab ro: missing or invalid FlashAnchor");
            halt();
        };
        let flash_size = anchor.flash_size.get();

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

        select_and_boot_rw::<B>(
            "sp3-ab ro",
            timer,
            slot_layout(),
            flash_size,
            rom_window_base,
            page,
            rom3_mode,
            EARLY_REGION.base,
            (RW_SCRATCH_BASE, RW_SCRATCH_SIZE),
        )
    }
}

#[cfg(all(feature = "ab-ro", target_os = "none"))]
pub use ro_entry::run_ro;
