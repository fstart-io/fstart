// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::layout::{Layout, Region};

const IMAGE: Region = Region::new(0x09d8_2000, 0x27_e000);
const EARLY: u64 = 0x0960_0000;
const FLASH: Region = Region::new(0xff00_0000, 0x100_0000);

pub const PSP_PARTITION_END: u32 = 0x8d_0000;
pub const RESET_FLASH_OFFSET: u32 = (FLASH.size - IMAGE.size) as u32;
pub const NVRAM: Region = Region::new(FLASH.base + 0xd5_0000, 0x3_0000);
pub const DEFERRED_BUFFER: Region = Region::new(0x09c0_0000, 0x2_0000);
/// APOB destination (BIOS directory entry `61h`; flash NV entry `63h` is 160 KiB).
pub const APOB: Region = Region::new(0x0a20_0000, 0x4_0000);

pub const LAYOUT: Layout = Layout {
    early: Region::new(EARLY, IMAGE.end() - EARLY),
    page_tables: EARLY,
    pdpts: 1,
    data: Region::new(0x0961_0000, 0x0980_0000 - 0x0961_0000),
    heap: Region::new(0x0980_0000, 0x40_0000),
    stack: Region::new(DEFERRED_BUFFER.end(), IMAGE.base - DEFERRED_BUFFER.end()),
    store: None,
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
