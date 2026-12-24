// SPDX-License-Identifier: MIT OR Apache-2.0
//! The FSP's system memory map hand-off block
//! (coreboot `vendorcode/intel/fsp/fsp2_0/skylake_sp/hob_memmap.h`).

use crate::xeon_sp::{MEMORY_UNIT, MemoryRange, RESERVED, Ranges, SystemMemory, VOLATILE};
use zerocopy::{
    FromBytes, Immutable, KnownLayout, Unaligned,
    little_endian::{U16, U32},
};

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

/// `None` when the block is truncated, or lists no DRAM or more than
/// fits.
pub fn parse(data: &[u8]) -> Option<SystemMemory> {
    let (header, rest) = Header::ref_from_prefix(data).ok()?;
    let (elements, _) =
        <[Element]>::ref_from_prefix_with_elems(rest, header.entries.into()).ok()?;
    let mut ranges = Ranges::new();
    for element in elements {
        let kind = element.kind.get();
        if kind & VOLATILE == 0 || kind & RESERVED != 0 {
            continue;
        }
        ranges
            .push(MemoryRange {
                base: u64::from(element.base.get()) << MEMORY_UNIT,
                size: u64::from(element.size.get()) << MEMORY_UNIT,
                socket: element.socket,
            })
            .ok()?;
    }
    (!ranges.is_empty()).then_some(SystemMemory {
        speed: header.speed.get(),
        ranges,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xeon_sp::bytes;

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
        let map = parse(&TIOGA_PASS).unwrap();
        assert_eq!((map.speed, bytes(&map.ranges)), (2666, 128 << 30));
        let range = |base, size, socket| MemoryRange { base, size, socket };
        assert!(map.ranges.iter().copied().eq([
            range(0, 2 << 30, 0),
            range(4 << 30, 62 << 30, 0),
            range(66 << 30, 64 << 30, 1),
        ]));
        assert_eq!(bytes(&map.above_4g()), 126 << 30);
    }

    #[test]
    fn reserved_and_non_volatile_ranges_are_not_dram() {
        for kind in [VOLATILE | RESERVED, 1 << 2] {
            let mut block = TIOGA_PASS;
            block[SECOND_KIND..][..2].copy_from_slice(&kind.to_le_bytes());
            let map = parse(&block).unwrap();
            assert_eq!(bytes(&map.ranges), 66 << 30);
        }
    }

    #[test]
    fn truncated_or_empty_blocks_are_rejected() {
        for length in [97, size_of::<Header>() - 1, 0] {
            assert!(parse(&TIOGA_PASS[..length]).is_none());
        }
        let mut block = TIOGA_PASS;
        block[core::mem::offset_of!(Header, entries)] = 0;
        assert!(parse(&block).is_none());
    }
}
