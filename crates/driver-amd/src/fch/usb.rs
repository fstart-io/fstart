// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the FCHs whose xHCIs the SMU sets up share ([`super::songshan`]
//! and [`super::tacoma`]): the register that tells the host to leave the
//! controllers alone, the SMU's configuration update, which writes a
//! field of a controller's register or runs an operation on a controller,
//! and the controller registers both FCHs program.
//!
//! The number of the message, the hosts an FCH has beside the two xHCIs,
//! the operations only it runs, the ports of each host and its PHYs'
//! tuning registers are the FCH's own.
use crate::{smn::SmnReg, smu::ARGUMENT_COUNT};
use core::marker::PhantomData;
use tock_registers::{
    RegisterLongName,
    fields::{Field, FieldValue},
    register_bitfields,
};

register_bitfields![u32,
    /// SMN 0x03810A84, 32 bits: what the USB setup is to leave out.
    pub Guard [
        /// The controllers are not set up at all.
        SKIP_CONTROLLERS OFFSET(9) NUMBITS(1) [],
        /// No PHY firmware is loaded ([`Operation::PHY_FIRMWARE`]).
        SKIP_PHY OFFSET(10) NUMBITS(1) []
    ],
    /// The fourth argument of a configuration update, 32 bits.
    pub Selector [
        /// The space of the register a write names, the operand of any
        /// other operation.
        OPERAND OFFSET(0) NUMBITS(8) [],
        /// The number of the host ([`Host`]).
        HOST OFFSET(20) NUMBITS(4) [],
        /// The code of the operation ([`Operation`]).
        OPERATION OFFSET(24) NUMBITS(8) []
    ],
    /// Space 1, 180114h, 32 bits: the DeviceRemovable bit of each port.
    /// The USB 2.0 ports start at bit 0 and the SuperSpeed ports at bit
    /// 16.
    pub Removable [
        /// The two USB 2.0 ports of a Songshan controller.
        USB2 OFFSET(0) NUMBITS(2) [],
        /// Its two SuperSpeed ports.
        USB3 OFFSET(16) NUMBITS(2) []
    ],
    /// Space 1, 180118h, 32 bits.
    pub RasControl [
        /// Set in Tacoma's setup; not publicly named.
        BIT8 OFFSET(8) NUMBITS(1) [],
        ENABLE OFFSET(12) NUMBITS(1) []
    ],
    /// Space 1, 180120h, 32 bits: the over-current input of each port, a
    /// nibble per port ([`over_current`]), Fh for none. The USB 2.0 ports
    /// come first.
    pub OverCurrent [
        /// The four ports of a Songshan controller.
        MAP OFFSET(0) NUMBITS(16) []
    ],
    /// Space 1, 180130h, 32 bits.
    pub PortControl [
        OVER_CURRENT_LOW OFFSET(8) NUMBITS(1) [],
        /// The SuperSpeed port the USB3 PHY tuning writes go to.
        PORT_SELECT OFFSET(12) NUMBITS(4) [],
        /// A bit per SuperSpeed port ([`force_gen1`]).
        FORCE_GEN1 OFFSET(16) NUMBITS(2) []
    ],
    /// Space 3, C12Ch, 32 bits: a register of the xHCI itself.
    pub Sparse [
        /// The phases of a control transfer go in separate (micro)frames.
        ENABLE OFFSET(17) NUMBITS(1) [],
        /// Cleared in Tacoma's setup; not publicly named.
        BIT18 OFFSET(18) NUMBITS(1) []
    ],
    /// Space 1, 11C004h + 400h * port, 32 bits: a USB 2.0 port's lane
    /// parameter control 1.
    pub Usb2Control1 [
        TXHSXVTUNE OFFSET(0) NUMBITS(2) [],
        TXRESTUNE OFFSET(2) NUMBITS(2) []
    ],
    /// Space 2, 120088h, 32 bits: a register of the USB3 PHY of the port
    /// [`PortControl::PORT_SELECT`] names. Its low nibble is not publicly
    /// named.
    pub Usb3Tune [
        A OFFSET(0) NUMBITS(3) [],
        B OFFSET(3) NUMBITS(1) [],
        TX_VBOOST_LVL OFFSET(4) NUMBITS(3) [],
        TX_VBOOST_LVL_EN OFFSET(7) NUMBITS(1) []
    ]
];

/// A host of the configuration updates, by its number in the selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Host(u8);
impl Host {
    /// The two xHCIs every FCH with these updates has.
    pub const XHCI0: Self = Self(0);
    pub const XHCI1: Self = Self(1);

    /// Host `number` of an FCH that has more than the two xHCIs. Panics
    /// above 15, which in a constant is a compile error.
    pub const fn new(number: u8) -> Self {
        assert!(number < 16, "the selector has four bits for the host");
        Self(number)
    }
}

/// What a configuration update does, by its code in the selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Operation(u8);
impl Operation {
    /// Replace the bits argument 1 masks, of the register whose offset is
    /// argument 0, with those of argument 2 ([`write`]).
    const WRITE: Self = Self(1);
    /// Load the firmware of the PHY the operand names.
    pub const PHY_FIRMWARE: Self = Self(0xc0);

    /// The operation with `code`, which one FCH has or which each gives
    /// its own meaning.
    pub const fn new(code: u8) -> Self {
        Self(code)
    }
}

pub const GUARD: SmnReg<Guard::Register> = SmnReg::new(0x0381_0a84);

/// A register a configuration update writes: its space and its offset in
/// a host.
#[derive(Clone, Copy)]
pub struct UsbReg<R: RegisterLongName> {
    space: u32,
    offset: u32,
    _register: PhantomData<R>,
}
impl<R: RegisterLongName> UsbReg<R> {
    pub const fn new(space: u32, offset: u32) -> Self {
        Self {
            space,
            offset,
            _register: PhantomData,
        }
    }
    /// The `index`th of a register array `stride` bytes apart.
    pub const fn at(self, index: usize, stride: u32) -> Self {
        Self::new(self.space, self.offset + index as u32 * stride)
    }
}

pub const REMOVABLE: UsbReg<Removable::Register> = UsbReg::new(1, 0x18_0114);
pub const RAS_CONTROL: UsbReg<RasControl::Register> = UsbReg::new(1, 0x18_0118);
pub const OVER_CURRENT: UsbReg<OverCurrent::Register> = UsbReg::new(1, 0x18_0120);
pub const PORT_CONTROL: UsbReg<PortControl::Register> = UsbReg::new(1, 0x18_0130);
pub const SPARSE: UsbReg<Sparse::Register> = UsbReg::new(3, 0xc12c);
/// Per USB 2.0 port, 400h apart.
pub const USB2_CONTROL1: UsbReg<Usb2Control1::Register> = UsbReg::new(1, 0x11_c004);
pub const USB3_TUNE: UsbReg<Usb3Tune::Register> = UsbReg::new(2, 0x12_0088);

/// Port `port`'s nibble of [`OverCurrent`], the SuperSpeed ports counted
/// on from the USB 2.0 ones. Panics above port 7, the last nibble.
pub const fn over_current(port: usize) -> Field<u32, OverCurrent::Register> {
    assert!(
        port < 8,
        "the register has a nibble for each of eight ports"
    );
    Field::new(0xf, 4 * port)
}
/// SuperSpeed port `port`'s bit of [`PortControl::FORCE_GEN1`]. Panics
/// above port 1, the last bit.
pub const fn force_gen1(port: usize) -> Field<u32, PortControl::Register> {
    assert!(port < 2, "the field has a bit for each of two ports");
    Field::new(1, 16 + port)
}

/// The arguments of the configuration update that writes `field` of `reg`
/// in `host`; the SMU keeps the register's other bits.
pub fn write<R: RegisterLongName>(
    host: Host,
    reg: UsbReg<R>,
    field: FieldValue<u32, R>,
) -> [u32; ARGUMENT_COUNT] {
    let selector = selector(host, Operation::WRITE, reg.space);
    [reg.offset, field.mask(), field.value, selector, 0, 0]
}

/// The arguments of the configuration update that runs `operation` on
/// `host`.
pub fn operation(host: Host, operation: Operation, operand: u32) -> [u32; ARGUMENT_COUNT] {
    [0, 0, 0, selector(host, operation, operand), 0, 0]
}

fn selector(host: Host, operation: Operation, operand: u32) -> u32 {
    (Selector::OPERAND.val(operand)
        + Selector::HOST.val(host.0.into())
        + Selector::OPERATION.val(operation.0.into()))
    .value
}
