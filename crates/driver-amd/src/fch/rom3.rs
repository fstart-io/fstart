//! How the x86 cores see the SPI flash: the 16 MiB ROM2 window below 4 GiB
//! and the 64 MiB ROM3 window above it.
//!
//! - **ROM2** `[FF00_0000h, 1_0000_0000h)` decodes 24-bit SPI addresses
//!   (PPR 55570 rev 3.16 §9.1.13 address mapping table, §9.2.9.2 "limited to a 24-bit
//!   address"). The PSP boot ROM sets which 16 MiB it shows while searching
//!   for the EFS (AMD #55758 rev 1.13 §4.1.7, Tables 21–22), so ROM2 shows the
//!   half whose EFS it took. `SPIx5C`\[SPI_ROM_page\] alone does not say which
//!   that is: a Turin in the half at 16 MiB of a 64 MiB part has 2 there.
//! - **ROM3** `[FD_0000_0000h, FD_0400_0000h)` (PPR 55570 §9.1.13, "LPC/SPI
//!   ROM_3", 64 MiB) is the flash above 4 GiB, inside the 12 GiB hole
//!   `[FD_0000_0000h, 1 TiB)` that DRAM and the DF's MMIO pools skip
//!   (`df::plan`, PSP_APOB §3.6; illumos `zen/physaddrs.h` names the hole
//!   and the SPI controller's 64 MiB flash aperture in it).

/// ROM3 window base (PPR 55570 §9.1.13).
pub const BASE: u64 = 0xFD_0000_0000;
