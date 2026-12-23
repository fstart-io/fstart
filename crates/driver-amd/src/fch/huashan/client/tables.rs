//! Literal client Huashan task tables.

use crate::window::Op;

/// Client ResetHwAcpi, FchHuashanPei 21073ef1-ff66-41ff-9bf4-a3e936db1901
/// VA 0x09dc8f78. The PM47 and IOAPIC decode writes following it use policy.
pub(super) const RESET_ACPI: &[Op] = &[
    Op::rmw(0x0302, 1, 0x04, 0x04),
    Op::rmw(0x03d2, 1, 0x30, 0x00),
    Op::rmw(0x0300, 1, 0x08, 0x77),
    Op::rmw(0x0308, 1, 0x01, 0x14),
    Op::rmw(0x0310, 1, 0x03, 0x00),
    Op::store(0x0354, 1, 0x50),
    Op::rmw(0x0374, 1, 0x09, 0x01),
    Op::rmw(0x03c4, 1, 0x11, 0x04),
    Op::rmw(0x03c2, 1, 0x40, 0x40),
    Op::rmw(0x03c4, 1, 0x04, 0x00),
    Op::rmw(0x0e6e, 1, 0x80, 0x80),
    Op::rmw(0x0e6f, 1, 0x08, 0x08),
];

/// Client SCI map, FchHuashanDxe 4735ec40-f0b8-4102-a4c1-2e83b6b0c0bd
/// RVA 0x8e20, after the five PMIO entries. SMIx79 is set by the task.
pub(super) const SCI_MAP: &[Op] = &[
    Op::store(0x0241, 1, 0x1),
    Op::store(0x0243, 1, 0x3),
    Op::store(0x0244, 1, 0x4),
    Op::store(0x0245, 1, 0x5),
    Op::store(0x0246, 1, 0x6),
    Op::store(0x0257, 1, 0x17),
    Op::store(0x0248, 1, 0x18),
    Op::rmw(0x0208, 1, 0x18, 0x0),
    Op::rmw(0x020e, 1, 0x08, 0x08),
    Op::store(0x0270, 1, 0x9),
    Op::store(0x026c, 1, 0xd),
    Op::store(0x025d, 1, 0x10),
    Op::store(0x025e, 1, 0x11),
    Op::store(0x0279, 1, 0xb),
];

/// Client fixed PCI_INTR routes, FchHuashanDxe
/// 4735ec40-f0b8-4102-a4c1-2e83b6b0c0bd RVA 0x8e80. The remaining rows
/// (F0h–F9h) are overwritten from policy before the table is applied.
pub(super) const PCI_INTR: &[(u8, u8)] = &[
    (0x80, 0x10),
    (0x81, 0x11),
    (0x82, 0x12),
    (0x83, 0x13),
    (0x97, 0x10),
    (0x9a, 0x10),
    (0xc3, 0x05),
    (0xe2, 0x07),
];
