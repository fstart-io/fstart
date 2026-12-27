// SPDX-License-Identifier: MIT OR Apache-2.0
//! Zeppelin cold-boot DRAM and flash layout.
//!
//! The PSP copies the BIOS reset image (BIOS directory entry 0x62: the last
//! `image.size` bytes of the flash) to `image.base`. The vendor firmware
//! uses 0x76000000-0x76ffffff the same way, which needs at least 2 GiB of
//! DRAM. The fstart FFS sits between the PSP partition and the reset image.
use crate::layout::{Layout, Region, SlotRam};

const EARLY: u64 = 0x7600_0000;
const IMAGE: Region = Region::new(0x76d0_0000, 0x30_0000);
const FLASH: Region = Region::new(0xff00_0000, 0x100_0000);

/// The end of the PSP partition: the EFS, PSP/BIOS directories and signed
/// blobs (the platform crate's `[package.metadata.fstart.amd.zeppelin]`
/// `partition-end`).
pub const PSP_PARTITION_END: u32 = 0x29_4000;
/// Where the PSP copies the reset image from.
pub const RESET_FLASH_OFFSET: u32 = (FLASH.size - IMAGE.size) as u32;
/// fstart's EFI variable store, outside both the FFS and PSP partition.
pub const NVRAM: Region = Region::new(FLASH.base + RESET_FLASH_OFFSET as u64 - 0x4_0000, 0x4_0000);
/// Warm-reset-preserved RAM buffer for CrabEFI deferred runtime variable
/// writes (128 KiB, inside `LAYOUT.early` between the heap and stack).
pub const DEFERRED_BUFFER: Region = Region::new(0x76a0_0000, 0x2_0000);

const _: () = assert!(NVRAM.base >= FLASH.base + PSP_PARTITION_END as u64);

pub const LAYOUT: Layout = Layout {
    early: Region::new(EARLY, IMAGE.end() - EARLY),
    page_tables: EARLY,
    pdpts: 1,
    data: Region::new(0x7601_0000, 0x7620_0000 - 0x7601_0000),
    heap: Region::new(0x7620_0000, 0x80_0000),
    stack: Region::new(0x76c0_0000, IMAGE.base - 0x76c0_0000),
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
    assert!(DEFERRED_BUFFER.base >= LAYOUT.heap.end());
    assert!(DEFERRED_BUFFER.end() <= LAYOUT.stack.base);
    assert!(DEFERRED_BUFFER.base >= LAYOUT.early.base);
    assert!(DEFERRED_BUFFER.end() <= LAYOUT.early.end());
    assert!(DEFERRED_BUFFER.base.is_multiple_of(0x1000));
    assert!(DEFERRED_BUFFER.size.is_multiple_of(0x1000));
};
