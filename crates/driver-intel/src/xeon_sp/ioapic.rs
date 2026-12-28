// SPDX-License-Identifier: MIT OR Apache-2.0
//! The I/O APIC in every I/O stack, which delivers the INTx of the stack's
//! root ports and integrated devices.

use super::IioStack;
use alloc::vec::Vec;
use fstart_acpi::platform::x86::IoApicConfig;
use fstart_arch::x86::ioapic::IoApic;
use fstart_pci::ecam::EcamDevice;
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

/// The I/O APIC's function on the stack's first bus.
pub(super) const FUNCTION: (u8, u8) = (5, 4);
/// GSIs of one I/O APIC.
const PINS: u8 = 8;
/// The PCH's I/O APIC comes first. It can have more pins than these.
pub(crate) const PCH_ID: u8 = 0;
pub(crate) const PCH_PINS: u8 = 24;
pub(crate) const FIRST_GSI: u8 = PCH_PINS;
/// GSIs are set aside for every stack a socket can have, so that they do not
/// depend on what is populated.
const STACKS: u8 = 6;

/// The GSI of interrupt `pin` (0 is INTA) of a function in `slot` on the
/// first bus of the stack whose GSIs start at `first`.
pub(crate) fn gsi(first: u8, slot: u8, pin: u8) -> Option<u8> {
    let input = match (slot, pin) {
        // The root ports, which only use INTA.
        (0..=3, 0) => 7,
        // The DMA engines.
        (4, _) => 2 + pin % 2,
        // The uncore's.
        (8.., 0) => 0,
        (8.., _) => 3 + pin,
        _ => return None,
    };
    Some(first + input)
}

pub(super) fn first_gsi(stack: &IioStack) -> u8 {
    FIRST_GSI + PINS * (STACKS * stack.socket + stack.index)
}

fn base(stack: &IioStack) -> Option<usize> {
    let device = EcamDevice::new(stack.first_bus, FUNCTION.0, FUNCTION.1);
    if !device.is_present() {
        return None;
    }
    // SAFETY: the stack's I/O APIC function.
    let bar = unsafe { device.register::<u16, ApicBase::Register>(0x40) };
    bar.is_set(ApicBase::ENABLE)
        .then(|| 0xfec0_0000 | usize::from(bar.read(ApicBase::ADDRESS)) << 8)
}

/// The I/O APICs with their stacks, whose IDs follow [`PCH_ID`].
fn all(stacks: &[IioStack]) -> impl Iterator<Item = (&IioStack, usize, u8)> {
    (PCH_ID + 1..)
        .zip(stacks)
        .filter_map(|(id, stack)| Some((stack, base(stack)?, id)))
}

/// Give the I/O APICs of `stacks` their IDs and mask their pins.
pub(super) fn initialize(stacks: &[IioStack]) {
    for (_, base, id) in all(stacks) {
        // SAFETY: the FSP enabled the I/O APIC there; the BSP owns it.
        let apic = unsafe { IoApic::new(base) };
        apic.set_id(id);
        apic.mask_all();
    }
}

pub(super) fn describe(stacks: &[IioStack]) -> Vec<IoApicConfig> {
    all(stacks)
        .map(|(stack, base, id)| config(stack, base, id))
        .collect()
}

/// One in every stack, in the 32 KiB the FSP gives each; the PCH's is at the
/// start of the first.
#[cfg(not(target_os = "none"))]
pub(super) fn baseline(stacks: &[IioStack]) -> Vec<IoApicConfig> {
    (1u8..)
        .zip(stacks)
        .map(|(id, stack)| {
            let base = match id {
                1 => 0xfec0_1000,
                _ => 0xfec0_0000 + 0x8000 * (usize::from(id) - 1),
            };
            config(stack, base, id)
        })
        .collect()
}

fn config(stack: &IioStack, base: usize, id: u8) -> IoApicConfig {
    IoApicConfig {
        id,
        base: base as u64,
        gsi_base: first_gsi(stack).into(),
    }
}

/// The I/O APIC of one of `stacks`, by its ID.
pub(super) fn ids(stacks: &[IioStack]) -> impl Iterator<Item = (&IioStack, u8)> {
    all(stacks).map(|(stack, _, id)| (stack, id))
}
