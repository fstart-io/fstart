// SPDX-License-Identifier: MIT OR Apache-2.0
//! The FSP's I/O hand-off block, "universal data"
//! (coreboot `vendorcode/intel/fsp/fsp2_0/skylake_sp/hob_iiouds.h`).

use crate::xeon_sp::{IioStack, IioStacks};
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
    sockets: [Socket; 2],
}

/// `IIO_RESOURCE_INSTANCE`.
#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct Socket {
    valid: u8,
    id: u8,
    _totals: [u8; 38],
    stacks: [Stack; 6],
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

/// The stacks with the uncore: the Ubox, the mesh with the power control
/// unit, and the memory controllers.
const UNCORE_STACKS: core::ops::Range<u8> = 0..3;

/// The stacks with buses behind them, by socket. `None` when the block is
/// truncated, has none, or lacks one of a socket's [`UNCORE_STACKS`].
pub fn stacks(data: &[u8]) -> Option<IioStacks> {
    let (platform, _) = Platform::ref_from_prefix(data).ok()?;
    let mut found = IioStacks::new();
    for socket in platform.sockets.iter().filter(|socket| socket.valid != 0) {
        for (index, stack) in (0..).zip(&socket.stacks) {
            // An absent stack has no bus range.
            if stack.first_bus >= stack.last_bus {
                continue;
            }
            let [io, io_last] = stack.io.map(|port| u64::from(port.get()));
            let [mem32, mem32_last] = stack.mem32.map(|address| u64::from(address.get()));
            let [mem64, mem64_last] = stack.mem64.map(|address| address.get());
            found
                .push(IioStack {
                    socket: socket.id,
                    index,
                    first_bus: stack.first_bus,
                    last_bus: stack.last_bus,
                    io: PciWindow::io(io, length(io, io_last)),
                    mem32: PciWindow::mmio(mem32, length(mem32, mem32_last)),
                    mem64: PciWindow::mmio(mem64, length(mem64, mem64_last)),
                    vtd: Some(stack.vtd.get()).filter(|base| *base != 0),
                })
                .ok()?;
        }
    }
    // Socket `n` is the `n`th, so no two records can pass for one.
    let complete = (0..)
        .zip(platform.sockets.iter().filter(|socket| socket.valid != 0))
        .all(|(id, socket)| {
            socket.id == id
                && UNCORE_STACKS.into_iter().all(|index| {
                    (found.iter()).any(|stack| (stack.socket, stack.index) == (id, index))
                })
        });
    (complete && !found.is_empty()).then_some(found)
}

/// The block's start on a Tioga Pass, up to the end of the sockets' I/O.
#[cfg(not(target_os = "none"))]
pub const TIOGA_PASS: &[u8; 848] = include_bytes!("testdata/tiogapass-uds.bin");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_socket_without_its_uncore_is_refused() {
        /// Where the second socket's record and its first stack's buses are.
        const SECOND: usize = 158 + size_of::<Socket>();
        const BUSES: usize = SECOND + 40 + 1;
        let mut block = *TIOGA_PASS;
        block[BUSES..BUSES + 2].fill(0);
        assert!(stacks(&block).is_none());
        // Nor does the first socket's stand in for it.
        block[SECOND + 1] = 0;
        assert!(stacks(&block).is_none());
    }

    #[test]
    fn every_stack_is_a_root_bridge_with_its_own_space() {
        let stacks = stacks(TIOGA_PASS).unwrap();
        assert!(stacks.iter().map(|s| (s.socket, s.index)).eq([
            (0, 0),
            (0, 1),
            (0, 2),
            (0, 3),
            (1, 0),
            (1, 1),
            (1, 2),
            (1, 3)
        ]));
        // What Linux lists for the second root bridge.
        assert_eq!(
            stacks[1],
            IioStack {
                socket: 0,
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
        let roots: heapless::Vec<_, 12> = (stacks.iter())
            .map(|stack| stack.root(0x8000_0000).unwrap())
            .collect();
        assert!(
            roots[1]
                .allocatable()
                .contains(&PciWindow::mmio(0x9d80_0000, 0xd7f_c000))
        );
        assert_eq!(fstart_pci::PciEcam::new(roots).unwrap().roots().len(), 8);
    }

    #[test]
    fn truncated_or_empty_blocks_are_rejected() {
        assert!(stacks(&TIOGA_PASS[..847]).is_none());
        let mut block = *TIOGA_PASS;
        for socket in 0..2 {
            block[158 + socket * size_of::<Socket>()] = 0;
        }
        assert!(stacks(&block).is_none());
    }
}
