// SPDX-License-Identifier: MIT OR Apache-2.0
//! The FSP's system memory map hand-off block
//! (coreboot `vendorcode/intel/fsp/fsp2_0/skylake_sp/hob_memmap.h`).

use super::SOCKETS;
use crate::xeon_sp::{
    Error, MEMORY_UNIT, MemoryRange, RESERVED, Ranges, SocketId, SystemMemory, VOLATILE,
};
use alloc::vec::Vec;
use core::num::NonZeroU32;
use fstart_core::memory_info::{
    FORM_FACTOR_DIMM, MEMORY_TYPE_DDR4, MemoryDevice, TYPE_DETAIL_LRDIMM, TYPE_DETAIL_REGISTERED,
    TYPE_DETAIL_SYNCHRONOUS,
};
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

const CHANNELS: usize = 6;
const SLOTS: usize = 2;

/// A module as its SPD describes it. The part number is longer than the
/// header says (seen on a Tioga Pass).
#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct Dimm {
    present: u8,
    _reserved1: [u8; 3],
    ranks: u8,
    _reserved2: u8,
    /// SPD byte 3: 1 is an RDIMM, 4 an LRDIMM.
    module: u8,
    _reserved3: [u8; 9],
    /// In units of 64 MiB.
    size: U16,
    _reserved4: [u8; 8],
    /// JEP106 bank with parity, and ID.
    vendor: [u8; 2],
    _reserved5: [u8; 26],
    serial: [u8; 4],
    part: [u8; 20],
    _reserved6: [u8; 34],
    /// The shortest clock cycle in femtoseconds.
    cycle: U32,
    _reserved7: [u8; 24],
}

#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct Channel {
    _reserved: [u8; 191],
    dimms: [Dimm; SLOTS],
}

#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct Socket {
    _reserved: [u8; 2075],
    channels: [Channel; CHANNELS],
}

#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct Map {
    header: Header,
    _elements: [Element; SOCKETS * 24],
    _reserved: [u8; 982],
    sockets: [Socket; SOCKETS],
}
const _: () = assert!(size_of::<Dimm>() == 140);

impl Dimm {
    fn describe(&self, speed: u16, channel: u8, slot: u8) -> MemoryDevice {
        let mut part_number = [b' '; 30];
        part_number[..self.part.len()].copy_from_slice(&self.part);
        let kind = match self.module & 0xf {
            1 => TYPE_DETAIL_REGISTERED,
            4 => TYPE_DETAIL_LRDIMM,
            _ => 0,
        };
        let [bank, id] = self.vendor;
        MemoryDevice {
            size_mib: (u32::from(self.size.get()) * 64).into(),
            configured_mts: speed.into(),
            // Two transfers in a cycle.
            max_mts: u32::checked_div(2_000_000_000, self.cycle.get())
                .and_then(|speed| u16::try_from(speed).ok())
                .unwrap_or(0)
                .into(),
            voltage_mv: 1200.into(),
            data_width: 64.into(),
            total_width: 72.into(),
            type_detail: (TYPE_DETAIL_SYNCHRONOUS | kind).into(),
            jedec_bank: bank & 0x7f,
            jedec_id: id,
            memory_type: MEMORY_TYPE_DDR4,
            form_factor: FORM_FACTOR_DIMM,
            ranks: self.ranks,
            serial: self.serial,
            part_number,
            ..MemoryDevice::empty(channel, slot)
        }
    }
}

/// The first `slots` slots of every channel, with the channels numbered
/// through all sockets. `None` when the block is truncated.
pub fn devices(data: &[u8], slots: usize) -> Option<Vec<MemoryDevice>> {
    let (map, _) = Map::ref_from_prefix(data).ok()?;
    let speed = map.header.speed.get();
    let channels = map.sockets.iter().flat_map(|socket| &socket.channels);
    let devices = (0u8..).zip(channels).flat_map(|(channel, wired)| {
        (0u8..)
            .zip(wired.dimms.iter().take(slots))
            .map(move |(slot, dimm)| {
                if dimm.present == 0 {
                    MemoryDevice::empty(channel, slot)
                } else {
                    dimm.describe(speed, channel, slot)
                }
            })
    });
    Some(devices.collect())
}

/// Which slots of a channel have a module.
pub type Slots = [bool; SLOTS];

/// The modules behind a memory controller that has any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Modules {
    /// In units of 64 MiB.
    pub size: NonZeroU32,
    pub channels: [Slots; CHANNELS / 2],
}

/// The modules of `socket`, by memory controller: the first three channels are
/// on the first. An error when the block is
/// truncated or has no such socket.
pub fn modules(data: &[u8], socket: SocketId) -> Result<[Option<Modules>; 2], Error> {
    let (map, _) = Map::ref_from_prefix(data).map_err(|_| Error::NoMemoryMap)?;
    let socket = (map.sockets.get(usize::from(u8::from(socket)))).ok_or(Error::NoMemoryMap)?;
    let (first, second) = socket.channels.split_at(CHANNELS / 2);
    Ok([first, second].map(|channels| {
        let present = |dimm: &&Dimm| dimm.present != 0;
        let size = (channels.iter().flat_map(|channel| &channel.dimms))
            .filter(present)
            .map(|dimm| u32::from(dimm.size.get()))
            .sum();
        Some(Modules {
            size: NonZeroU32::new(size)?,
            channels: core::array::from_fn(|channel| {
                (channels[channel].dimms.each_ref()).map(|dimm| present(&dimm))
            }),
        })
    }))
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
                socket: SocketId::new(element.socket),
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
    const TIOGA_PASS: &[u8; 98] = include_bytes!("testdata/tiogapass-memory-map.bin");
    /// Where its second element's type is.
    const SECOND_KIND: usize = size_of::<Header>() + 2 * size_of::<Element>() - 2;

    #[test]
    fn both_sockets_memory_is_found() {
        let map = parse(TIOGA_PASS).unwrap();
        assert_eq!((map.speed, bytes(&map.ranges)), (2666, 128 << 30));
        let range = |base, size, socket| MemoryRange {
            base,
            size,
            socket: SocketId::new(socket),
        };
        assert!(map.ranges.iter().copied().eq([
            range(0, 2 << 30, 0),
            range(4 << 30, 62 << 30, 0),
            range(66 << 30, 64 << 30, 1),
        ]));
    }

    #[test]
    fn reserved_and_non_volatile_ranges_are_not_dram() {
        for kind in [VOLATILE | RESERVED, 1 << 2] {
            let mut block = *TIOGA_PASS;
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
        let mut block = *TIOGA_PASS;
        block[core::mem::offset_of!(Header, entries)] = 0;
        assert!(parse(&block).is_none());
    }
}
