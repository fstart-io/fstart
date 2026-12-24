// SPDX-License-Identifier: MIT OR Apache-2.0
//! The FSP's system memory map hand-off block
//! (coreboot `vendorcode/intel/fsp/fsp2_0/skylake_sp/hob_memmap.h`).

use fstart_fsp::hob::Guid;
use zerocopy::{
    FromBytes, Immutable, KnownLayout, Unaligned,
    little_endian::{U16, U32},
};

pub const SYSTEM_MEMORY_MAP: Guid = Guid([
    0x15, 0x00, 0x87, 0xf8, 0x94, 0x69, 0x98, 0x4b, 0x95, 0xa2, 0xbd, 0x56, 0xda, 0x91, 0xc0, 0x7f,
]);

/// Addresses and sizes count 64 MiB.
const UNIT: u32 = 26;

#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct Header {
    _ranges_by_half: [U32; 8],
    _size: U32,
    speed: U16,
    _modes: [u8; 18],
    entries: u8,
    _limits: [u8; 2],
}
// As a C compiler lays out `struct SystemMemoryMapHob`.
const _: () = {
    assert!(core::mem::offset_of!(Header, speed) == 36);
    assert!(core::mem::offset_of!(Header, entries) == 56);
    assert!(size_of::<Header>() == 59);
    assert!(size_of::<Element>() == 13);
};

#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct Element {
    _node: u8,
    socket: u8,
    _interleave: u8,
    base: U32,
    size: U32,
    kind: U16,
}

/// Element types: DRAM (with or without a memory-side cache), reserved.
const VOLATILE: u16 = 0b11;
const RESERVED: u16 = 1 << 8;

/// DRAM behind one socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryRange {
    pub base: u64,
    pub size: u64,
    pub socket: u8,
}

/// Two sockets have at most two ranges each here: one that starts below
/// 4 GiB and those above. More means interleaving this has not seen.
const MAX_RANGES: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ranges {
    ranges: [MemoryRange; MAX_RANGES],
    count: usize,
}

impl Ranges {
    const EMPTY: Self = Self {
        ranges: [MemoryRange {
            base: 0,
            size: 0,
            socket: 0,
        }; MAX_RANGES],
        count: 0,
    };

    fn push(&mut self, range: MemoryRange) -> Option<()> {
        *self.ranges.get_mut(self.count)? = range;
        self.count += 1;
        Some(())
    }

    pub fn iter(&self) -> impl Iterator<Item = &MemoryRange> {
        self.ranges[..self.count].iter()
    }

    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.iter().map(|range| range.size).sum()
    }

    #[must_use]
    pub fn above_4g(&self) -> Self {
        let mut high = Self::EMPTY;
        for range in self.iter().filter(|range| range.base >= 1 << 32) {
            // As many as came in fit.
            let _ = high.push(*range);
        }
        high
    }
}

pub struct SystemMemory {
    /// Transfer rate in MT/s.
    pub speed: u16,
    pub ranges: Ranges,
}

impl SystemMemory {
    /// `None` when the block is truncated, or lists no DRAM or more than
    /// fits.
    pub fn parse(data: &[u8]) -> Option<Self> {
        let (header, rest) = Header::ref_from_prefix(data).ok()?;
        let (elements, _) =
            <[Element]>::ref_from_prefix_with_elems(rest, header.entries.into()).ok()?;
        let mut ranges = Ranges::EMPTY;
        for element in elements {
            let kind = element.kind.get();
            if kind & VOLATILE == 0 || kind & RESERVED != 0 {
                continue;
            }
            ranges.push(MemoryRange {
                base: u64::from(element.base.get()) << UNIT,
                size: u64::from(element.size.get()) << UNIT,
                socket: element.socket,
            })?;
        }
        (ranges.count != 0).then_some(Self {
            speed: header.speed.get(),
            ranges,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The used start of the block on a Tioga Pass with 64 GiB per socket.
    const TIOGA_PASS: [u8; 98] = [
        0, 0, 0, 0, 32, 0, 0, 0, 64, 0, 0, 0, 224, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 8, 0, 0, 106, 10, 0, 0, 0, 12, 0, 3, 0, 0, 0, 0, 6, 6, 0, 10, 8, 0, 1, 3, 3, 2,
        6, 0, 0, 3, 0, 0, 0, 0, 32, 0, 0, 0, 1, 0, 0, 0, 3, 64, 0, 0, 0, 224, 3, 0, 0, 1, 0, 2, 1,
        3, 32, 4, 0, 0, 0, 4, 0, 0, 1, 0,
    ];
    /// Where its second element's type is.
    const SECOND_KIND: usize = size_of::<Header>() + 2 * size_of::<Element>() - 2;

    #[test]
    fn both_sockets_memory_is_found() {
        let map = SystemMemory::parse(&TIOGA_PASS).unwrap();
        assert_eq!((map.speed, map.ranges.bytes()), (2666, 128 << 30));
        let range = |base, size, socket| MemoryRange { base, size, socket };
        assert!(map.ranges.iter().copied().eq([
            range(0, 2 << 30, 0),
            range(4 << 30, 62 << 30, 0),
            range(66 << 30, 64 << 30, 1),
        ]));
        assert_eq!(map.ranges.above_4g().bytes(), 126 << 30);
    }

    #[test]
    fn reserved_and_non_volatile_ranges_are_not_dram() {
        for kind in [VOLATILE | RESERVED, 1 << 2] {
            let mut block = TIOGA_PASS;
            block[SECOND_KIND..][..2].copy_from_slice(&kind.to_le_bytes());
            let map = SystemMemory::parse(&block).unwrap();
            assert_eq!(map.ranges.bytes(), 66 << 30);
        }
    }

    #[test]
    fn truncated_or_empty_blocks_are_rejected() {
        for length in [97, size_of::<Header>() - 1, 0] {
            assert!(SystemMemory::parse(&TIOGA_PASS[..length]).is_none());
        }
        let mut block = TIOGA_PASS;
        block[core::mem::offset_of!(Header, entries)] = 0;
        assert!(SystemMemory::parse(&block).is_none());
    }
}
