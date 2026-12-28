// SPDX-License-Identifier: MIT OR Apache-2.0
//! The PCI root bridges of a system: every I/O stack of every socket is one.

use crate::sunrise_point::early;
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

/// What the PCI allocator must keep off for a VT-d unit's registers, at the end
/// of the stack's `mem32`.
const VTD_SIZE: u64 = 0x4000;

/// Configuration space of 256 buses.
pub(super) const ECAM_SIZE: u64 = 256 << 20;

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
            // Described by the DMAR.
            role: PciRole::Fixed,
            range: PciWindow::mmio(base.into(), VTD_SIZE),
        });
        // The first bridge speaks for configuration space of the whole segment
        // and for what the PCH stack forwards outside its windows: the legacy
        // VGA range and the flash controller, which stays where the FSP
        // expects it.
        let first = (self.first_bus == 0).then_some([
            PciRole::Own.mmio(ecam_base.into(), ECAM_SIZE),
            PciRole::Forwarded.mmio(0xa_0000, 0x2_0000),
            PciRole::Forwarded.mmio(early::SPI_BASE as u64, 0x1000),
        ]);
        PciRoot::new(
            info,
            [self.io, self.mem32, self.mem64]
                .map(window)
                .into_iter()
                .chain(vtd)
                .chain(first.into_iter().flatten()),
        )
    }
}
