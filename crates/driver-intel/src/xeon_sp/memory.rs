// SPDX-License-Identifier: MIT OR Apache-2.0
//! The DRAM an FSP reports, in the terms every generation shares.

use fstart_fsp::hob::Guid;

/// The hand-off block with the memory map; its layout differs.
pub(crate) const SYSTEM_MEMORY_MAP: Guid = Guid([
    0x15, 0x00, 0x87, 0xf8, 0x94, 0x69, 0x98, 0x4b, 0x95, 0xa2, 0xbd, 0x56, 0xda, 0x91, 0xc0, 0x7f,
]);

/// Addresses and sizes in it count 64 MiB.
pub(crate) const MEMORY_UNIT: u32 = 26;

/// Element types: DRAM (with or without a memory-side cache), reserved.
pub(crate) const VOLATILE: u16 = 0b11;
pub(crate) const RESERVED: u16 = 1 << 8;

/// DRAM behind one socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryRange {
    pub base: u64,
    pub size: u64,
    pub socket: u8,
}

/// Two sockets have at most two ranges each here: one that starts below
/// 4 GiB and those above. More means interleaving this has not seen.
pub type Ranges = heapless::Vec<MemoryRange, 16>;

/// How much memory `ranges` are.
pub(crate) fn bytes(ranges: &[MemoryRange]) -> u64 {
    ranges.iter().map(|range| range.size).sum()
}

pub struct SystemMemory {
    /// Transfer rate in MT/s.
    pub speed: u16,
    pub ranges: Ranges,
}

impl SystemMemory {
    #[must_use]
    pub fn above_4g(&self) -> Ranges {
        let mut high = self.ranges.clone();
        high.retain(|range| range.base >= 1 << 32);
        high
    }
}
