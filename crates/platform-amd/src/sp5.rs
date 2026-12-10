// SPDX-License-Identifier: MIT OR Apache-2.0
//! A paired SP5 flash: one 32 MiB part whose lower 16 MiB carry one SoC's
//! PSP firmware and reset image and whose upper 16 MiB another's, each with
//! its own EFS (Genoa's and Turin's; the boot ROM picks the half by the
//! EFS generation word). The host plan builds a stage per half
//! ([`crate::host`]'s paired image) and each half's stage runs the flow of
//! its SoC ([`crate::flow::start`]).
//!
//! Where a half's reset image and APOB are is the board's
//! ([`crate::board::Board::SP5_HALVES`]): its vendor's PSP directories and
//! APCBs decide it, not the SoC.
use crate::{
    board::SocId,
    layout::{Layout, Region},
};

/// The size of the flash part: two 16 MiB halves.
pub const PART_SIZE: u32 = 32 << 20;

/// One half of a paired SP5 flash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Half {
    /// The SoC whose PSP firmware the half holds.
    pub soc: SocId,
    /// Its stage's layout: the reset image (BIOS directory entry 0x62),
    /// the stage's DRAM and the ROM window of the half.
    pub layout: Layout,
    /// Where the PSP writes the APOB (BIOS directory entry 0x61).
    pub apob: Region,
    /// The native EFI settings store in the half's ROM window, outside its
    /// FFS ([`crate::options`]).
    pub nvram: Option<Region>,
    /// Warm-reset-preserved RAM for CrabEFI's deferred runtime variable
    /// writes, inside `layout.early` and disjoint from stack, heap and APOB.
    pub deferred_buffer: Option<Region>,
}

impl Half {
    /// The reset image in the half's ROM window: it ends the window, and
    /// unlike the FFS it differs between the halves.
    pub const fn reset_image(&self) -> Region {
        let flash = self.layout.flash;
        Region::new(flash.end() - self.layout.image.size, self.layout.image.size)
    }
}
