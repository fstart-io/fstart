// SPDX-License-Identifier: MIT OR Apache-2.0
//! The PCI root bridges of a system: every I/O stack of every socket is one.

use fstart_pci::{PciEcamError, PciResource, PciRole, PciRoot, PciRootInfo, PciWindow};

/// An I/O stack that the FSP gave buses and address space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IioStack {
    pub socket: u8,
    /// Its number in the socket.
    pub index: u8,
    pub first_bus: u8,
    pub last_bus: u8,
    pub io: PciWindow,
    pub mem32: PciWindow,
    pub mem64: PciWindow,
    /// The registers of the stack's VT-d unit, inside `mem32`.
    pub vtd: Option<u32>,
}

/// Two sockets of six stacks each.
pub type IioStacks = heapless::Vec<IioStack, 12>;

/// A VT-d unit's registers, which the PCI allocator must keep off: what
/// coreboot sizes on Skylake-SP, the end of the stack's `mem32`.
const VTD_SIZE: u64 = 0x4000;

impl IioStack {
    /// The stack as a PCI root bridge of segment 0.
    pub fn root(&self, ecam_base: u32) -> Result<PciRoot, PciEcamError> {
        let info = PciRootInfo {
            segment: 0,
            ecam_base: ecam_base.into(),
            bus_start: self.first_bus,
            bus_end: self.last_bus,
        };
        let window = |range| PciResource {
            role: PciRole::Window,
            range,
        };
        let vtd = self.vtd.map(|base| PciResource {
            role: PciRole::Own,
            range: PciWindow::mmio(base.into(), VTD_SIZE),
        });
        PciRoot::new(
            info,
            [self.io, self.mem32, self.mem64]
                .map(window)
                .into_iter()
                .chain(vtd),
        )
    }
}
