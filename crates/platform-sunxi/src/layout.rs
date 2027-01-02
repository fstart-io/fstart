//! Allwinner sunxi address maps shared by the build plans and the stages.
//!
//! Every sunxi SoC places DRAM at `0x4000_0000`, loads its mainstage at
//! `0x4100_0000` with the handoff page below it, and places its eGON image
//! at SD/MMC offset `0x2000`. On-chip SRAM moves between generations, so
//! each SoC has a [`Layout`] returned by [`SunxiSoc::layout`].

use fstart_core::handoff::HANDOFF_MAX_SIZE;

use crate::facts::SunxiSoc;

/// Physical DRAM window base shared by all supported sunxi SoCs.
pub const DRAM_BASE: u64 = 0x4000_0000;
/// Maximum DRAM address covered by the 1 GiB window (controller probes live).
pub const DRAM_END: u64 = 0x8000_0000;
/// DRAM destination shared by every sunxi mainstage.
pub const MAINSTAGE_LOAD_ADDR: u64 = 0x4100_0000;
/// Handoff buffer one page below the mainstage.
pub const HANDOFF_ADDR: u64 = 0x40ff_f000;
/// Standard eGON boot-image offset on SD/MMC (8 KiB).
pub const EGON_MMC_OFFSET: u64 = 0x2000;
/// Alternate eGON boot-image offset on SD/MMC (128 KiB, H3/H5 GPT-safe slot).
pub const EGON_MMC_HIGH_OFFSET: u64 = 0x0002_0000;
/// Dedicated DRAM workspace reserved for loading and patching the FDT in place.
pub const FDT_WORKSPACE_SIZE: u64 = 64 * 1024;

/// RAM OpenSBI keeps on the D1: the first 2 MiB of DRAM, the alignment its
/// RV64 `fw_dynamic` needs.
pub const OPENSBI_ADDR: u64 = DRAM_BASE;
pub const OPENSBI_SIZE: u64 = 0x20_0000;

/// Fixed address map for one sunxi SoC generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    /// On-chip SRAM base where the BROM loads the eGON bootblock.
    pub sram_base: u64,
    /// On-chip SRAM size available to the bootblock.
    pub sram_size: u64,
    /// Physical DRAM base.
    pub dram_base: u64,
    /// Upper bound of the DRAM window validated by the platform.
    pub dram_end: u64,
    /// DRAM address where the bootblock loads the mainstage.
    pub mainstage_load_addr: u64,
    /// DRAM address where the bootblock writes the stage handoff.
    pub handoff_addr: u64,
    /// Default eGON image offset on SD/MMC0.
    pub egon_mmc_offset: u64,
}

const fn sunxi_layout(sram_base: u64, sram_size: u64) -> Layout {
    Layout {
        sram_base,
        sram_size,
        dram_base: DRAM_BASE,
        dram_end: DRAM_END,
        mainstage_load_addr: MAINSTAGE_LOAD_ADDR,
        handoff_addr: HANDOFF_ADDR,
        egon_mmc_offset: EGON_MMC_OFFSET,
    }
}

/// A20 (sun7i): 32 KiB SRAM A1 at `0x0`.
pub const A20: Layout = sunxi_layout(0x0000_0000, 0x8000);
/// H3/H2+ (sun8i): 32 KiB SRAM A1 at `0x0`.
pub const H3: Layout = sunxi_layout(0x0000_0000, 0x8000);
/// H5 (sun50i): 32 KiB SRAM A1 at `0x10000`.
pub const H5: Layout = sunxi_layout(0x0001_0000, 0x8000);
/// D1 (sun20i): 128 KiB SRAM at `0x20000`.
pub const D1: Layout = sunxi_layout(0x0002_0000, 0x2_0000);

impl SunxiSoc {
    /// Fixed SRAM, DRAM, mainstage, handoff, and eGON MMC layout for this SoC.
    #[must_use]
    pub const fn layout(self) -> Layout {
        match self {
            Self::A20 => A20,
            Self::H3 => H3,
            Self::H5 => H5,
            Self::D1 => D1,
        }
    }
}

const _: () = {
    assert!(HANDOFF_ADDR >= DRAM_BASE);
    assert!(HANDOFF_ADDR + HANDOFF_MAX_SIZE as u64 <= MAINSTAGE_LOAD_ADDR);
    assert!(MAINSTAGE_LOAD_ADDR < DRAM_END);
    assert!(OPENSBI_ADDR + OPENSBI_SIZE <= HANDOFF_ADDR);
    assert!(A20.sram_size > 0 && H3.sram_size > 0 && H5.sram_size > 0 && D1.sram_size > 0);
};
