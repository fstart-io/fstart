// SPDX-License-Identifier: MIT OR Apache-2.0
//! Siena (SP6 / RS) RO/A/B flash/DRAM layout constants and RO entrypoint.

use crate::ab::{AB_NVRAM_OFFSET, AB_RO_SIZE, AB_RW_IMAGE_OFFSET, AB_RW_IMAGE_SIZE};
use crate::layout::{Layout, Region};
use crate::sp3::layout::{EARLY_REGION, IMAGE_END};
use fstart_ffs::slot_state::{SlotExtent, SlotLayout};

pub const STATE_SECTOR_0: u32 = 0x80_0000;
pub const STATE_SECTOR_1: u32 = 0x80_1000;
pub const SLOT_A_OFFSET: u32 = 0x84_0000;
pub const SLOT_SIZE: u32 = 0x38_0000;
pub const SLOT_B_OFFSET: u32 = SLOT_A_OFFSET + SLOT_SIZE;

pub const RO_DRAM_BASE: u64 = IMAGE_END - AB_RO_SIZE as u64;
pub const RW_IMAGE_BASE: u64 = EARLY_REGION.base + AB_RW_IMAGE_OFFSET;
pub const RW_SCRATCH_BASE: u64 = EARLY_REGION.base + 0x30_0000;
pub const RW_SCRATCH_SIZE: u64 = 0x50_0000;

/// Siena RO/A/B slot layout inside the 16 MiB SPI flash.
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

/// Siena RO selector stage layout: 512 KiB image at `0x75f8_0000..0x7600_0000`,
/// 8 PDPTs at `0x7500_0000`, small scratch BSS/heap/stack at `0x7501_0000..0x750d_0000`
/// (well below Siena's APOB at `0x7590_0000`).
pub const RO_LAYOUT: Layout = Layout {
    early: Region::new(EARLY_REGION.base, IMAGE_END - EARLY_REGION.base),
    page_tables: EARLY_REGION.base,
    pdpts: 8,
    data: Region::new(0x7501_0000, 0x4_0000),
    heap: Region::new(0x7505_0000, 0x4_0000),
    stack: Region::new(0x7509_0000, 0x4_0000),
    store: None,
    image: Region::new(RO_DRAM_BASE, AB_RO_SIZE as u64),
    flash: Region::new(fstart_amdfw_format::ROM2_BASE, 0x100_0000),
    ffs: None,
}
.check();

const _: () = {
    assert!(STATE_SECTOR_0.is_multiple_of(0x1_0000));
    assert!(SLOT_B_OFFSET + SLOT_SIZE == AB_NVRAM_OFFSET);
    assert!(RW_IMAGE_BASE + AB_RW_IMAGE_SIZE == RO_DRAM_BASE);
};

#[cfg(all(feature = "ab-ro", target_os = "none"))]
mod ro_entry {
    use super::*;
    use crate::ab::ROM3_ABSENT;
    use crate::ab::ro::{halt, log_spi_lock_state, select_and_boot_rw};
    use crate::board::Board;
    use fstart_arch::x86::cpu::msr::NativeMsr;
    use fstart_driver_amd::ccx;
    use fstart_driver_amd::ccx::tsc::Tsc;
    use fstart_driver_amd::fch::{self, FchHw};
    use fstart_driver_amd::window::Window;
    use fstart_driver_uart::ns16550::{Ns16550, Ns16550Config};
    use tock_registers::interfaces::{ReadWriteable, Readable};

    /// Execute the Siena (SP6 / RS) RO selector stage and jump to RW.
    pub fn run_ro<B: Board>(early_init: fn(&fch::Native<Tsc>), console_cfg: Ns16550Config) -> ! {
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

        select_and_boot_rw::<B>(
            "siena-ab ro",
            timer,
            slot_layout(),
            0x100_0000,
            fstart_amdfw_format::ROM2_BASE,
            0,
            ROM3_ABSENT,
            EARLY_REGION.base,
            (RW_SCRATCH_BASE, RW_SCRATCH_SIZE),
        )
    }
}

#[cfg(all(feature = "ab-ro", target_os = "none"))]
pub use ro_entry::run_ro;
