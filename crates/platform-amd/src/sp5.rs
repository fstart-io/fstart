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
    layout::{Layout, Region, SlotRam},
};

/// The size of the flash part: two 16 MiB halves.
pub const PART_SIZE: u32 = 32 << 20;

/// The slots' RAM of a Turin or paired image: between the stack and the lowest
/// APOB.
pub const SLOT_RAM: SlotRam = SlotRam {
    workspace: SlotRam::WORKSPACE,
    variables: Region::new(0x75b0_0000, 0x2_0000),
    pages: 0x75b2_0000,
};

/// One half of a paired SP5 flash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Half {
    /// The SoC whose PSP firmware the half holds.
    pub soc: SocId,
    /// Where the half starts in the part: what its stage's ROM window
    /// shows from.
    pub offset: u32,
    /// Its stage's layout: the reset image (BIOS directory entry 0x62),
    /// the stage's DRAM and the ROM window of the half.
    pub layout: Layout,
    /// Where the PSP writes the APOB (BIOS directory entry 0x61).
    pub apob: Region,
}
