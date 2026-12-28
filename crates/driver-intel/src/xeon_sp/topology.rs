// SPDX-License-Identifier: MIT OR Apache-2.0
//! The sockets of a system as the FSP describes them, each with its I/O stacks
//! and the units of its generation. A socket that lacks a stack with one of its
//! units is refused while this is built, so nobody has to look for one later.

use super::Error;
use crate::sunrise_point::early;
use fstart_pci::{
    PciEcamError, PciResource, PciRole, PciRoot, PciRootInfo, PciWindow, ecam::EcamDevice,
};

/// What there is room for.
pub const MAX_SOCKETS: usize = 2;
/// Of one socket.
pub const MAX_STACKS: usize = 6;

/// A socket by the number the FSP gives it, which is also its number in APIC
/// IDs and its NUMA node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SocketId(u8);

impl SocketId {
    pub(crate) const fn new(id: u8) -> Self {
        Self(id)
    }
}

impl From<SocketId> for u8 {
    fn from(SocketId(id): SocketId) -> Self {
        id
    }
}

impl From<SocketId> for u32 {
    fn from(SocketId(id): SocketId) -> Self {
        id.into()
    }
}

impl ufmt::uDisplay for SocketId {
    fn fmt<W: ufmt::uWrite + ?Sized>(
        &self,
        f: &mut ufmt::Formatter<'_, W>,
    ) -> Result<(), W::Error> {
        ufmt::uDisplay::fmt(&self.0, f)
    }
}

/// An I/O stack that the FSP gave buses and address space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IioStack {
    /// Its number in the socket. An absent stack leaves a gap.
    pub index: u8,
    pub first_bus: u8,
    pub last_bus: u8,
    pub io: PciWindow,
    pub mem32: PciWindow,
    pub mem64: PciWindow,
    /// The registers of the stack's VT-d unit, inside `mem32`.
    pub vtd: Option<u32>,
}

pub type Stacks = heapless::Vec<IioStack, MAX_STACKS>;

/// What the PCI allocator must keep off for a VT-d unit's registers, at the end
/// of the stack's `mem32`.
const VTD_SIZE: u64 = 0x4000;

/// Configuration space of 256 buses.
pub(super) const ECAM_SIZE: u64 = 256 << 20;

impl IioStack {
    /// A function of the processor itself, all of which are on the first bus.
    pub(crate) fn function(&self, device: u8, function: u8) -> EcamDevice {
        EcamDevice::new(self.first_bus, device, function)
    }

    /// The PCH is on bus 0.
    pub(crate) fn has_pch(&self) -> bool {
        self.first_bus == 0
    }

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
        // The bridge with the PCH speaks for configuration space of the whole
        // segment and for what the stack forwards outside its windows: the
        // legacy VGA range and the flash controller, which stays where the FSP
        // expects it.
        let pch = self.has_pch().then_some([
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
                .chain(pch.into_iter().flatten()),
        )
    }
}

/// A populated socket. `U` has the units of its generation, bound to where they
/// are.
#[derive(Debug)]
pub struct Socket<U> {
    pub id: SocketId,
    pub uncore: U,
    stacks: Stacks,
}

impl<U> Socket<U> {
    pub(crate) fn new(id: SocketId, uncore: U, stacks: Stacks) -> Self {
        Self { id, uncore, stacks }
    }
}

/// The populated sockets.
#[derive(Debug)]
pub struct Topology<U> {
    /// With the boot processor, and the PCH on its first stack.
    boot: Socket<U>,
    others: heapless::Vec<Socket<U>, { MAX_SOCKETS - 1 }>,
}

impl<U> Topology<U> {
    /// `sockets` must be numbered from 0, with the PCH on the first stack of the
    /// first.
    pub(crate) fn new(
        mut sockets: impl Iterator<Item = Result<Socket<U>, Error>>,
    ) -> Result<Self, Error> {
        let boot = sockets.next().ok_or(Error::Topology)??;
        let mut others = heapless::Vec::new();
        for socket in sockets {
            others.push(socket?).map_err(|_| Error::Topology)?;
        }
        let topology = Self { boot, others };
        let numbered = (0..)
            .zip(topology.sockets())
            .all(|(id, socket)| socket.id == SocketId(id));
        if !numbered || !topology.boot.stacks.first().is_some_and(IioStack::has_pch) {
            return Err(Error::Topology);
        }
        Ok(topology)
    }

    pub fn sockets(&self) -> impl Iterator<Item = &Socket<U>> {
        core::iter::once(&self.boot).chain(&self.others)
    }

    /// For what affects the whole system once the boot processor's socket has
    /// it.
    pub fn boot_last(&self) -> impl Iterator<Item = &Socket<U>> {
        self.others.iter().chain([&self.boot])
    }

    pub fn socket_count(&self) -> u16 {
        1 + self.others.len() as u16
    }

    /// The PCI root bridges, one for every stack.
    pub fn bridges(&self) -> impl Iterator<Item = Bridge<'_>> {
        let stacks = self
            .sockets()
            .flat_map(|socket| socket.stacks.iter().map(|stack| (socket.id, stack)));
        (0..).zip(stacks).map(|(ordinal, (socket, stack))| Bridge {
            ordinal,
            socket,
            stack,
        })
    }
}

/// A stack in its place in the system.
#[derive(Debug, Clone, Copy)]
pub struct Bridge<'a> {
    /// Its number among the populated stacks of all sockets.
    pub ordinal: u8,
    pub socket: SocketId,
    pub stack: &'a IioStack,
}

/// Of the root bridges in ACPI, by [`Bridge::ordinal`].
pub(super) const ROOT_NAMES: [&str; MAX_SOCKETS * MAX_STACKS] = [
    "PC00", "PC01", "PC02", "PC03", "PC04", "PC05", "PC06", "PC07", "PC08", "PC09", "PC0A", "PC0B",
];
