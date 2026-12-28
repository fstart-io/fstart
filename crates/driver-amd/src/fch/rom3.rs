//! How the x86 cores see the SPI flash: the 16 MiB ROM2 window below 4 GiB
//! and the 64 MiB ROM3 window above it.
//!
//! - **ROM2** `[FF00_0000h, 1_0000_0000h)` decodes 24-bit SPI addresses
//!   (PPR 55570 rev 3.16 §9.1.13 address mapping table, §9.2.9.2 "limited to a 24-bit
//!   address"). Bits 24/25 come from `SPIx5C` Addr32_Ctrl3\[SPI_ROM_page\]:
//!   page `p` shows SPI `[p × 16 MiB, (p + 1) × 16 MiB)` (the 16 MiB pages
//!   in the order 0-1-2-3 for `p = 0`, 1-0-3-2 for `p = 1`). The PSP boot
//!   ROM sets the page while searching for the EFS (AMD #55758 rev 1.13
//!   §4.1.7, Tables 21–22: XOR\[24\] = `SPIx5C[0]`, XOR\[25\]), so ROM2
//!   shows the half whose EFS it took.
//! - **ROM3** `[FD_0000_0000h, FD_0400_0000h)` (PPR 55570 §9.1.13, "LPC/SPI
//!   ROM_3", 64 MiB) is the flash above 4 GiB, inside the 12 GiB hole
//!   `[FD_0000_0000h, 1 TiB)` that DRAM and the DF's MMIO pools skip
//!   (`df::plan`, PSP_APOB §3.6; illumos `zen/physaddrs.h` names the hole
//!   and the SPI controller's 64 MiB flash aperture in it).

use tock_registers::interfaces::Readable;
use tock_registers::register_bitfields;

use super::FchHw;
use crate::window::Window;

/// ROM3 window base (PPR 55570 §9.1.13).
pub const BASE: u64 = 0xFD_0000_0000;
/// A ROM2 page (one flash half on SP3).
pub const PAGE_SIZE: u32 = 16 << 20;

/// SPIx5C Addr32_Ctrl3 (AMD #55758 §4.1.7).
pub const ADDR32_CTRL3: u32 = 0x5C;

register_bitfields![u32,
    /// SPIx5C FCH::ITF::SPI::Addr32_Ctrl3.
    pub ADDR32_CTRL3 [
        /// XOR\[25:24\] of host and PSP SPI addresses: the 16 MiB page ROM2
        /// shows.
        SPI_ROM_PAGE OFFSET(0) NUMBITS(2) []
    ]
];

/// The SPI ROM page ROM2 currently shows.
pub fn rom_page<H: FchHw>(hw: &H) -> u8 {
    hw.mmio()
        .reg::<u32, ADDR32_CTRL3::Register>(super::SPI_BASE + ADDR32_CTRL3)
        .read(ADDR32_CTRL3::SPI_ROM_PAGE) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fch::model::fch;

    #[test]
    fn rom_page_reads_spix5c() {
        let hw = fch();
        hw.mmio
            .put(crate::fch::SPI_BASE + ADDR32_CTRL3, 4, 0xffff_fffd);
        assert_eq!(rom_page(&hw), 1);
    }
}
