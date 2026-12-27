// SPDX-License-Identifier: MIT OR Apache-2.0
//! The cold-boot DRAM and flash layout of the AM4 SoCs.
//!
//! The image keeps the PSP firmware of the board's vendor image
//! ([`crate::host::vendor`]). Its BIOS directories, one per CPU family of
//! the socket, all name the same reset image, so the stage takes that one's
//! place: in the flash and in the DRAM the PSP copies it to. The vendor
//! firmware runs its PEI phase in the 16 MiB that end with the image, and so
//! does the stage. The FFS takes the flash its DXE volumes leave.
use crate::layout::{Layout, Region, SlotRam};

const IMAGE: Region = Region::new(0x09d8_2000, 0x27_e000);
const EARLY: u64 = 0x0960_0000;
const FLASH: Region = Region::new(0xff00_0000, 0x100_0000);

/// The end of the vendor's PSP firmware: the EFS, the Promontory firmware,
/// the PSP and BIOS directories, the signed blobs and the areas the PSP
/// and the ABL write.
pub const PSP_PARTITION_END: u32 = 0x8d_0000;
/// Where the vendor's BIOS directories have the reset image.
pub const RESET_FLASH_OFFSET: u32 = (FLASH.size - IMAGE.size) as u32;
/// fstart's EFI variable store, below the reset image's erase block.
pub const NVRAM: Region = Region::new(FLASH.base + 0xd5_0000, 0x3_0000);
/// Reserved DRAM buffer for CrabEFI's deferred runtime variable writes.
pub const DEFERRED_BUFFER: Region = Region::new(0x09c0_0000, 0x2_0000);
/// Where the ABL writes the APOB: the BIOS directories' entry 61h. The
/// vendor firmware keeps 160 KiB of flash for it (entry 63h).
pub const APOB: Region = Region::new(0x0a20_0000, 0x4_0000);

/// Above the deferred writes and the slots' pages.
const STACK: u64 = 0x09c3_0000;

pub const LAYOUT: Layout = Layout {
    early: Region::new(EARLY, IMAGE.end() - EARLY),
    page_tables: EARLY,
    pdpts: 1,
    data: Region::new(0x0961_0000, 0x0980_0000 - 0x0961_0000),
    heap: Region::new(0x0980_0000, 0x40_0000),
    stack: Region::new(STACK, IMAGE.base - STACK),
    store: None,
    slots: Some(SlotRam {
        workspace: SlotRam::WORKSPACE,
        pages: DEFERRED_BUFFER.end(),
        compression: fstart_core::Compression::Lz4,
    }),
    image: IMAGE,
    flash: FLASH,
    ffs: Some(Region::new(
        FLASH.base + PSP_PARTITION_END as u64,
        NVRAM.base - (FLASH.base + PSP_PARTITION_END as u64),
    )),
}
.check();

const _: () = {
    assert!(NVRAM.end() <= FLASH.base + RESET_FLASH_OFFSET as u64);
    assert!(DEFERRED_BUFFER.base >= LAYOUT.heap.end());
    assert!(DEFERRED_BUFFER.end() <= LAYOUT.stack.base);
    assert!(!APOB.overlaps(&LAYOUT.early));
};
