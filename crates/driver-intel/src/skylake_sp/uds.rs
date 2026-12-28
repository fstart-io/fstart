// SPDX-License-Identifier: MIT OR Apache-2.0
//! The FSP's I/O hand-off block, "universal data"
//! (coreboot `vendorcode/intel/fsp/fsp2_0/skylake_sp/hob_iiouds.h`).

use super::{SOCKETS, STACKS, Topology, uncore::Uncore};
use crate::xeon_sp::{self, Error, IioStack, SocketId, Stacks};
use fstart_fsp::hob::Guid;
use fstart_pci::PciWindow;
use zerocopy::{
    FromBytes, Immutable, KnownLayout, Unaligned,
    little_endian::{U16, U32, U64},
};

pub const UNIVERSAL_DATA: Guid = Guid([
    0xa1, 0x96, 0xf3, 0x7f, 0x7d, 0xee, 0x1e, 0x43, 0xba, 0x53, 0x8f, 0xca, 0x12, 0x7c, 0x44, 0xc0,
]);

/// `PLATFORM_DATA` up to the sockets' I/O, for the FSP's two sockets.
#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct Platform {
    _links_and_memory: [u8; 158],
    sockets: [Socket; SOCKETS],
}

/// `IIO_RESOURCE_INSTANCE`.
#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct Socket {
    valid: u8,
    id: u8,
    _totals: [u8; 38],
    stacks: [Stack; STACKS],
    _ports: [u8; 47],
}

/// `STACK_RES`. Limits are the last address.
#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct Stack {
    _personality: u8,
    first_bus: u8,
    last_bus: u8,
    io: [U16; 2],
    _ioapic: [U32; 2],
    mem32: [U32; 2],
    mem64: [U64; 2],
    vtd: U32,
}

// As a C compiler lays them out.
const _: () = {
    assert!(size_of::<Socket>() == 345);
    assert!(core::mem::offset_of!(Socket, stacks) == 40);
    assert!(size_of::<Stack>() == 43);
    assert!(core::mem::offset_of!(Stack, mem32) == 15);
    assert!(core::mem::offset_of!(Stack, vtd) == 39);
};

/// How many addresses are from `first` to `last`; none if they are swapped or
/// the same, as for a stack without the resource.
fn length(first: u64, last: u64) -> u64 {
    if first < last { last - first + 1 } else { 0 }
}

/// The sockets the block describes. It is an error if it is truncated or if a
/// socket lacks a stack its uncore is on.
pub fn topology(data: &[u8]) -> Result<Topology, Error> {
    let (platform, _) = Platform::ref_from_prefix(data).map_err(|_| Error::Topology)?;
    let populated = platform.sockets.iter().filter(|socket| socket.valid != 0);
    Topology::new(populated.map(|socket| {
        let id = SocketId::new(socket.id);
        // An absent stack has no bus range.
        let stacks: Stacks = (0..)
            .zip(&socket.stacks)
            .filter(|(_, stack)| stack.first_bus < stack.last_bus)
            .map(|(index, stack)| stack.describe(index))
            .collect();
        let uncore = Uncore::locate(id, &stacks)?;
        Ok(xeon_sp::Socket::new(id, uncore, stacks))
    }))
}

impl Stack {
    fn describe(&self, index: u8) -> IioStack {
        let [io, io_last] = self.io.map(|port| u64::from(port.get()));
        let [mem32, mem32_last] = self.mem32.map(|address| u64::from(address.get()));
        let [mem64, mem64_last] = self.mem64.map(|address| address.get());
        IioStack {
            index,
            first_bus: self.first_bus,
            last_bus: self.last_bus,
            io: PciWindow::io(io, length(io, io_last)),
            mem32: PciWindow::mmio(mem32, length(mem32, mem32_last)),
            mem64: PciWindow::mmio(mem64, length(mem64, mem64_last)),
            vtd: Some(self.vtd.get()).filter(|base| *base != 0),
        }
    }
}

/// The block's start on a Tioga Pass, up to the end of the sockets' I/O.
#[cfg(not(target_os = "none"))]
pub const TIOGA_PASS: &[u8; 848] = include_bytes!("testdata/tiogapass-uds.bin");

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    /// Where the records of the sockets start: a byte that is set for a
    /// populated one, then its number.
    const RECORDS: [usize; 2] = [158, 158 + size_of::<Socket>()];

    #[test]
    fn a_socket_without_its_uncore_is_refused() {
        // The buses of the second socket's first stack.
        const BUSES: usize = RECORDS[1] + 40 + 1;
        let mut block = *TIOGA_PASS;
        block[BUSES..BUSES + 2].fill(0);
        assert!(topology(&block).is_err());
    }

    #[test]
    fn two_sockets_with_one_number_are_refused() {
        let mut block = *TIOGA_PASS;
        block[RECORDS[1] + 1] = 0;
        assert!(topology(&block).is_err());
    }

    #[test]
    fn every_stack_is_a_root_bridge_with_its_own_space() {
        let topology = topology(TIOGA_PASS).unwrap();
        let bridges: Vec<_> = topology.bridges().collect();
        assert!(
            (bridges.iter())
                .map(|bridge| (bridge.ordinal, u8::from(bridge.socket), bridge.stack.index))
                .eq([
                    (0, 0, 0),
                    (1, 0, 1),
                    (2, 0, 2),
                    (3, 0, 3),
                    (4, 1, 0),
                    (5, 1, 1),
                    (6, 1, 2),
                    (7, 1, 3)
                ])
        );
        // What Linux lists for the second root bridge.
        assert_eq!(
            *bridges[1].stack,
            IioStack {
                index: 1,
                first_bus: 0x17,
                last_bus: 0x39,
                io: PciWindow::io(0x4000, 0x2000),
                mem32: PciWindow::mmio(0x9d80_0000, 0xd80_0000),
                mem64: PciWindow::mmio(0x3800_4000_0000, 0x4000_0000),
                vtd: Some(0xaaff_c000),
            }
        );
        // The allocator takes them together only if they do not overlap.
        let roots: Vec<_> = (bridges.iter())
            .map(|bridge| bridge.stack.root(0x8000_0000).unwrap())
            .collect();
        assert!(
            roots[1]
                .allocatable()
                .contains(&PciWindow::mmio(0x9d80_0000, 0xd7f_c000))
        );
        assert_eq!(fstart_pci::PciEcam::new(roots).unwrap().roots().len(), 8);
    }

    #[test]
    fn truncated_blocks_and_those_without_sockets_are_refused() {
        assert!(topology(&TIOGA_PASS[..847]).is_err());
        let mut block = *TIOGA_PASS;
        for record in RECORDS {
            block[record] = 0;
        }
        assert!(topology(&block).is_err());
    }
}
