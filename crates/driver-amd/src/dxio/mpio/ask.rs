// SPDX-License-Identifier: MIT OR Apache-2.0
//! The ASK, MPIO's 52-byte description of one port: the S8040's V2.00
//! AmdNbioPei (instruction-checked, trained on the S8040 and the Onyx);
//! openSIL's Genoa MPIO code names the fields.
//!
//! A die translates the board's lanes to one of its PCIe wrappers
//! ([`Mapping`]) and `encode` builds the ASK from that and the board's
//! [`Port`]; where the trained port then is in PCI is a [`Binding`].

use tock_registers::{LocalRegisterCopy, register_bitfields};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned, little_endian::U32};

register_bitfields![u32,
    pub Lane [
        START OFFSET(0) NUMBITS(16) [],
        COUNT OFFSET(16) NUMBITS(6) [],
        REVERSED OFFSET(22) NUMBITS(1) [],
        CONTROLLER OFFSET(28) NUMBITS(4) []
    ],
    pub Handle [
        GPIO OFFSET(0) NUMBITS(8) [],
        CHANNEL OFFSET(8) NUMBITS(8) [],
        ANCILLARY OFFSET(16) NUMBITS(16) []
    ],
    pub Device [
        FUNCTION OFFSET(0) NUMBITS(3) [],
        DEVICE OFFSET(3) NUMBITS(5) []
    ],
    pub Link [
        PRESENT OFFSET(0) NUMBITS(1) [],
        EARLY OFFSET(1) NUMBITS(1) [],
        COMPLIANCE OFFSET(2) NUMBITS(1) [],
        HOTPLUG OFFSET(4) NUMBITS(4) [],
        MAX_SPEED OFFSET(8) NUMBITS(4) [],
        TARGET_SPEED OFFSET(12) NUMBITS(4) []
    ],
    /// ASK+14h, 32-bit: connector indices and logical bridge ID.
    pub Transport [
        HFC OFFSET(0) NUMBITS(8) [],
        DFC OFFSET(8) NUMBITS(8) [],
        LOGICAL_BRIDGE OFFSET(16) NUMBITS(5) []
    ],
    // The S8040's engine lookup compares ASK+0x22 with the native engine's
    // wrapper-local PortId. This is NOT the global devfn-remap slot/LBID.
    pub Status [
        STATE OFFSET(0) NUMBITS(4) [],
        LOCAL_PORT_ID OFFSET(16) NUMBITS(8) []
    ]
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum LinkSpeed {
    Auto = 0,
    Gen1,
    Gen2,
    Gen3,
    Gen4,
    Gen5,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pcie,
    Sata,
}

/// Native port policy, not AGESA's packed 0x21b-byte engine descriptor.
/// Fields absent here (ancillary PHY overrides, CXL, UBM) are not claimed
/// implemented. No serialization of unknown host padding is necessary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Port {
    pub start: u8,
    pub end: u8,
    pub kind: Kind,
    pub gpio_group: u8,
    pub present: bool,
    /// Requested device/function, not the trained result BDF; (0,0) = auto.
    pub device: u8,
    pub function: u8,
    pub max_speed: LinkSpeed,
    pub target_speed: LinkSpeed,
    pub compliance: bool,
    pub early_train: bool,
    pub hotplug: u8,
}
impl Port {
    pub const fn pcie(start: u8, end: u8) -> Self {
        Self {
            start,
            end,
            kind: Kind::Pcie,
            gpio_group: 1,
            present: true,
            device: 0,
            function: 0,
            max_speed: LinkSpeed::Auto,
            target_speed: LinkSpeed::Auto,
            compliance: false,
            early_train: false,
            hotplug: 0,
        }
    }
}

/// The actual retained-firmware entry: 13 little-endian dwords, no native
/// pointer, no implicit padding. Reserved/output words start zero.
#[derive(Clone, Copy, Debug, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
pub struct Ask {
    lane: U32,
    handle: U32,
    device: U32,
    link: U32,
    phy: U32,
    transport: U32,
    reserved0: [U32; 2],
    status: U32,
    reserved1: [U32; 4],
}
const _: () = assert!(size_of::<Ask>() == 0x34);

impl Ask {
    pub fn bytes(&self) -> &[u8] {
        self.as_bytes()
    }
    /// Only bits20:16 change when resending after training.
    pub fn set_logical_bridge(&mut self, id: u8) -> Result<(), Error> {
        if id >= 32 {
            return Err(Error::LogicalBridge(id));
        }
        self.transport.set(
            Transport::LOGICAL_BRIDGE
                .val(id.into())
                .modify(self.transport.get()),
        );
        Ok(())
    }
    /// Brh ASK+14h/+15h: HFC and DFC indices (V241 properties 37h/38h).
    pub(super) fn set_connector(&mut self, hfc: u8, dfc: u8) {
        let connector = Transport::HFC.val(hfc.into()) + Transport::DFC.val(dfc.into());
        self.transport.set(connector.modify(self.transport.get()));
    }

    pub fn training_state(&self) -> u32 {
        self.status.get()
    }
    pub fn lane(&self) -> LocalRegisterCopy<u32, Lane::Register> {
        LocalRegisterCopy::new(self.lane.get())
    }
    pub fn status(&self) -> LocalRegisterCopy<u32, Status::Register> {
        LocalRegisterCopy::new(self.status.get())
    }
    pub fn kind(&self) -> Option<Kind> {
        match Lane::CONTROLLER.read(self.lane.get()) {
            0 => Some(Kind::Pcie),
            1 => Some(Kind::Sata),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mapping {
    pub root_index: u8,
    pub wrapper: u8,
    pub start: u8,
    pub end: u8,
    pub reversed: bool,
}

/// A trained PCIe port in PCI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    /// The ASK, and the board port it was sent as, by index.
    pub ask: usize,
    pub port: usize,
    pub ios: u8,
    pub slot: u8,
    pub devfn: u8,
    /// The index of `devfn` in the die's native devfns.
    pub logical_bridge: u8,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    RootIndex(u8),
    DuplicateRoot(u8),
    NoLaneWindow,
    CrossesWindow,
    Width(u8),
    DeviceFunction,
    Hotplug(u8),
    LogicalBridge(u8),
}

/// Build the common ASK after the silicon-specific lane translation.
pub(in crate::dxio) fn encode(
    mapping: Mapping,
    port: &Port,
    ancillary_index: u16,
) -> Result<Ask, Error> {
    if port.device > 31 || port.function > 7 {
        return Err(Error::DeviceFunction);
    }
    if port.hotplug > 7 {
        return Err(Error::Hotplug(port.hotplug));
    }
    let width = mapping.end - mapping.start + 1;
    if ![1, 2, 4, 8, 16].contains(&width) {
        return Err(Error::Width(width));
    }
    let mut lane = LocalRegisterCopy::<u32, Lane::Register>::new(0);
    lane.write(
        Lane::START.val(mapping.start.into())
            + Lane::COUNT.val(width.into())
            + Lane::REVERSED.val(mapping.reversed.into())
            + Lane::CONTROLLER.val(u32::from(port.kind == Kind::Sata)),
    );
    let mut handle = LocalRegisterCopy::<u32, Handle::Register>::new(0);
    handle.write(
        Handle::GPIO.val(port.gpio_group.into()) + Handle::ANCILLARY.val(ancillary_index.into()),
    );
    let mut device = LocalRegisterCopy::<u32, Device::Register>::new(0);
    device
        .write(Device::DEVICE.val(port.device.into()) + Device::FUNCTION.val(port.function.into()));
    let mut link = LocalRegisterCopy::<u32, Link::Register>::new(0);
    link.write(
        Link::PRESENT.val(port.present.into())
            + Link::EARLY.val(port.early_train.into())
            + Link::COMPLIANCE.val(port.compliance.into())
            + Link::HOTPLUG.val(port.hotplug.into())
            + Link::MAX_SPEED.val(port.max_speed as u32)
            + Link::TARGET_SPEED.val(if port.early_train {
                1
            } else {
                port.target_speed as u32
            }),
    );
    Ok(Ask {
        lane: lane.get().into(),
        handle: handle.get().into(),
        device: device.get().into(),
        link: link.get().into(),
        phy: 0.into(),
        transport: 0.into(),
        reserved0: [0.into(); 2],
        status: 0.into(),
        reserved1: [0.into(); 4],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dxio::rs::build;
    #[test]
    fn returned_local_port_is_not_the_host_assigned_logical_bridge() {
        let (_, mut ask) = build(&[0], &Port::pcie(0, 3), 0).unwrap();
        ask.status.set(0x0005_0006);
        assert_eq!(ask.status().read(Status::STATE), 6);
        assert_eq!(ask.status().read(Status::LOCAL_PORT_ID), 5);
        assert_eq!(Transport::LOGICAL_BRIDGE.read(ask.transport.get()), 0);
        ask.set_logical_bridge(2).unwrap();
        assert_eq!(ask.status().read(Status::LOCAL_PORT_ID), 5);
        assert_eq!(Transport::LOGICAL_BRIDGE.read(ask.transport.get()), 2);
        assert_eq!(ask.lane().read(Lane::START), 0);
    }
    #[test]
    fn packed_fields_and_validation() {
        let port = Port {
            device: 3,
            function: 4,
            max_speed: LinkSpeed::Gen5,
            target_speed: LinkSpeed::Gen4,
            early_train: true,
            compliance: true,
            hotplug: 5,
            ..Port::pcie(80, 83)
        };
        let (_, mut ask) = build(&[3], &port, 0x1234).unwrap();
        assert_eq!(ask.device.get(), 0x1c);
        assert_eq!(ask.handle.get(), 0x1234_0001);
        assert_eq!(ask.link.get(), 0x1557, "early forces Gen1 target");
        ask.set_logical_bridge(31).unwrap();
        assert_eq!(ask.set_logical_bridge(32), Err(Error::LogicalBridge(32)));
        assert_eq!(
            build(
                &[0],
                &Port {
                    device: 32,
                    ..Port::pcie(0, 3)
                },
                0
            )
            .unwrap_err(),
            Error::DeviceFunction
        );
        assert_eq!(
            build(&[0], &Port::pcie(0, 2), 0).unwrap_err(),
            Error::Width(3)
        );
        assert_eq!(ask.training_state(), 0);
    }
}
