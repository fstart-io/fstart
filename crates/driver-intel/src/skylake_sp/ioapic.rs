// SPDX-License-Identifier: MIT OR Apache-2.0
//! The I/O APIC in every I/O stack, which delivers the INTx of the stack's
//! root ports and integrated devices.

use super::{SOCKETS, STACKS};
use crate::{
    southbridge::pirq::PciPin,
    xeon_sp::{Bridge, PCH_IO_APIC_ID, PCH_IO_APIC_PINS, StackIoApic},
};
use fstart_acpi::platform::x86::IoApicConfig;

use tock_registers::{interfaces::Readable, register_bitfields};

register_bitfields![u16,
    /// `ABAR`, offset 0x40 (16-bit) of the I/O APIC function: where it is in
    /// the I/O APIC page range.
    ApicBase [
        /// Address bits 19:8.
        ADDRESS OFFSET(0) NUMBITS(12) [],
        ENABLE OFFSET(15) NUMBITS(1) []
    ]
];

/// By device and function.
const FUNCTION: (u8, u8) = (5, 4);
/// GSIs of one I/O APIC.
const PINS: u8 = 8;
/// The PCH's come first.
const FIRST_GSI: u8 = PCH_IO_APIC_PINS;
// `_PRT` takes GSIs of 8 bits here.
const _: () = assert!(FIRST_GSI as usize + PINS as usize * SOCKETS * STACKS <= 256);

/// The first GSI of `bridge`'s stack. They are set aside for every stack a
/// socket can have, so that they do not depend on what is populated.
fn first_gsi(bridge: &Bridge<'_>) -> u8 {
    FIRST_GSI + PINS * (STACKS as u8 * u8::from(bridge.socket) + bridge.stack.index)
}

/// The GSI of interrupt `pin` of a function in `slot` on the first bus of
/// `bridge`.
pub(super) fn gsi(bridge: &Bridge<'_>, slot: u8, pin: PciPin) -> Option<u8> {
    let input = match (slot, pin) {
        // The root ports, which only use INTA.
        (0..=3, PciPin::A) => 7,
        // The DMA engines.
        (4, PciPin::A | PciPin::C) => 2,
        (4, PciPin::B | PciPin::D) => 3,
        // The uncore's.
        (8.., PciPin::A) => 0,
        (8.., PciPin::B) => 4,
        (8.., PciPin::C) => 5,
        (8.., PciPin::D) => 6,
        _ => return None,
    };
    Some(first_gsi(bridge) + input)
}

/// The I/O APIC of `bridge`'s stack at `base`.
fn describe(bridge: &Bridge<'_>, base: u64) -> StackIoApic {
    StackIoApic {
        config: IoApicConfig {
            id: PCH_IO_APIC_ID + 1 + bridge.ordinal,
            base,
            gsi_base: first_gsi(bridge).into(),
        },
        function: FUNCTION,
    }
}

/// The I/O APIC of `bridge`'s stack, if the FSP enabled it.
pub(super) fn find(bridge: &Bridge<'_>) -> Option<StackIoApic> {
    let device = bridge.stack.function(FUNCTION.0, FUNCTION.1);
    if !device.is_present() {
        return None;
    }
    // SAFETY: the stack's I/O APIC function.
    let bar = unsafe { device.register::<u16, ApicBase::Register>(0x40) };
    bar.is_set(ApicBase::ENABLE).then(|| {
        let base = 0xfec0_0000 | u64::from(bar.read(ApicBase::ADDRESS)) << 8;
        describe(bridge, base)
    })
}

/// In the 32 KiB the FSP gives each stack; the PCH's is at the start of the
/// first.
#[cfg(not(target_os = "none"))]
pub(super) fn baseline(bridge: &Bridge<'_>) -> StackIoApic {
    let base = match bridge.ordinal {
        0 => 0xfec0_1000,
        ordinal => 0xfec0_0000 + 0x8000 * u64::from(ordinal),
    };
    describe(bridge, base)
}
