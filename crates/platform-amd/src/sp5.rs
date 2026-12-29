// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{
    board::SocId,
    layout::{Layout, Region},
};

const END: u64 = 0x7600_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub soc: SocId,
    /// APOB region (BIOS directory entry `0x61`), up to the reset image.
    pub apob: u64,
    /// Reset image (BIOS directory entry `0x62`).
    pub reset: u64,
}

impl Placement {
    pub const fn apob(&self) -> Region {
        Region::new(self.apob, self.reset - self.apob)
    }

    pub const fn check(&self) -> bool {
        self.layout().stack.end() <= self.apob && self.apob < self.reset
    }

    pub const fn layout(&self) -> Layout {
        const EARLY: u64 = 0x7500_0000;
        Layout {
            early: Region::new(EARLY, END - EARLY),
            page_tables: EARLY,
            // 128 PDPTs reach Turin's ECAM at 0x3ffb_0000_0000; Genoa's below
            // 4 GiB needs the first.
            pdpts: if matches!(self.soc, SocId::Turin) {
                128
            } else {
                8
            },
            data: Region::new(0x7510_0000, 0x30_0000),
            heap: Region::new(0x7540_0000, 0x60_0000),
            stack: Region::new(0x75a0_0000, 0x10_0000),
            store: None,
            image: Region::new(self.reset, END - self.reset),
            flash: Region::new(0xff00_0000, 0x100_0000),
            ffs: Some(Region::new(0xff80_0000, 0x4a_0000)),
        }
    }
}
