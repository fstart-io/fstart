// SPDX-License-Identifier: MIT OR Apache-2.0
//! Richtek RT8894, the two-rail (CPU and SoC) regulator controller of AM4
//! boards, on the SMBus.
//!
//! There is no public register description. The registers and masks are those
//! of MSI's RT8894ComboAM4Pei 64d7559d-a6c4-45c7-a144-59c5ba16ab15
//! (0x09eecd26, 0x09eed838), the names those of the Setup options it applies.
use crate::present;
use fstart_core::services::{ServiceError, smbus::SmBus};
use tock_registers::fields::FieldValue;
use tock_registers::{RegisterLongName, register_bitfields};

register_bitfields![u8,
    /// 50h, 8 bits: the protections of both rails.
    Protection [
        OVER_CURRENT OFFSET(0) NUMBITS(1) [],
        OVER_VOLTAGE OFFSET(1) NUMBITS(1) [],
        UNDER_VOLTAGE OFFSET(2) NUMBITS(1) []
    ],
    /// 0Bh (CPU) and 2Bh (SoC), 8 bits. Level 0 is MSI's default; 1 to 3 are
    /// 120, 140 and 160 %.
    CurrentLimit [
        LEVEL OFFSET(0) NUMBITS(2) []
    ],
    /// 0Ah (CPU) and 2Ah (SoC), 8 bits. Level 0 is MSI's default; 1 to 3 are
    /// 475, 525 and 575 mV under, and 375, 425 and 475 mV over the voltage.
    VoltageLimit [
        UNDER OFFSET(0) NUMBITS(2) [],
        OVER OFFSET(2) NUMBITS(2) []
    ],
    /// 00h (CPU) and 20h (SoC), 8 bits. All 0: the CPU's VID alone decides.
    Manual [
        OFFSET_VOLTAGE OFFSET(0) NUMBITS(2) [],
        /// Cleared with the load line, on the SoC rail only.
        SOC_BIT3 OFFSET(3) NUMBITS(1) [],
        LOAD_LINE OFFSET(4) NUMBITS(1) [],
        VOLTAGE OFFSET(5) NUMBITS(3) []
    ],
    /// 04h (CPU) and 24h (SoC), 8 bits.
    LoadLine [
        CODE OFFSET(0) NUMBITS(5) [
            Default = 0x0a
        ]
    ]
];

const PROTECTION: u8 = 0x50;
/// Writes are taken between [`UNLOCKED`] and [`LOCKED`].
const LOCK: u8 = 0x53;
const UNLOCKED: u8 = 0x5a;
const LOCKED: u8 = 0xff;

/// The registers of a rail.
struct Rail {
    manual: u8,
    load_line: u8,
    voltage_limit: u8,
    current_limit: u8,
    /// The manual voltage, and the offsets up and down.
    codes: [u8; 3],
    manual_bits: FieldValue<u8, Manual::Register>,
}

fn rails() -> [Rail; 2] {
    let manual = Manual::OFFSET_VOLTAGE.val(0) + Manual::LOAD_LINE::CLEAR + Manual::VOLTAGE.val(0);
    [
        Rail {
            manual: 0x00,
            load_line: 0x04,
            voltage_limit: 0x0a,
            current_limit: 0x0b,
            codes: [0x13, 0x03, 0x11],
            manual_bits: manual,
        },
        Rail {
            manual: 0x20,
            load_line: 0x24,
            voltage_limit: 0x2a,
            current_limit: 0x2b,
            codes: [0x32, 0x23, 0x30],
            manual_bits: manual + Manual::SOC_BIT3::CLEAR,
        },
    ]
}

/// Protect both rails of the controller at the 7-bit `address` at the
/// default levels, and leave their voltages to the CPU: no manual voltage,
/// offset or load line.
///
/// Each register is read first, written only if it has to change, and read
/// back; the first failure ends the setup. The levels come before the
/// protections, and a manual mode ends before its values are cleared.
///
/// [`ServiceError::NoDevice`] only without a controller at `address`.
pub fn set_defaults(bus: &mut dyn SmBus, address: u8) -> Result<(), ServiceError> {
    bus.write_byte(address, LOCK, LOCKED)?;
    present(program(&mut Chip { bus, address }))
}

fn program(chip: &mut Chip<'_>) -> Result<(), ServiceError> {
    let rails = rails();
    for rail in &rails {
        chip.modify(rail.current_limit, CurrentLimit::LEVEL.val(0))?;
        chip.modify(
            rail.voltage_limit,
            VoltageLimit::OVER.val(0) + VoltageLimit::UNDER.val(0),
        )?;
    }
    chip.modify(
        PROTECTION,
        Protection::OVER_CURRENT::SET
            + Protection::OVER_VOLTAGE::SET
            + Protection::UNDER_VOLTAGE::SET,
    )?;
    for rail in &rails {
        chip.modify(rail.manual, rail.manual_bits)?;
        for code in rail.codes {
            chip.update(code, |_| 0)?;
        }
        chip.modify(rail.load_line, LoadLine::CODE::Default)?;
    }
    Ok(())
}

struct Chip<'a> {
    bus: &'a mut dyn SmBus,
    address: u8,
}

impl Chip<'_> {
    fn modify<R: RegisterLongName>(
        &mut self,
        register: u8,
        field: FieldValue<u8, R>,
    ) -> Result<(), ServiceError> {
        self.update(register, |old| field.modify(old))
    }

    fn update(&mut self, register: u8, new: impl FnOnce(u8) -> u8) -> Result<(), ServiceError> {
        // The chip may have taken an unlock the bus reports as failed, so it
        // is locked again in any case.
        let unlocked = self.bus.write_byte(self.address, LOCK, UNLOCKED);
        let result = unlocked.and_then(|()| self.exchange(register, new));
        let locked = self.bus.write_byte(self.address, LOCK, LOCKED);
        if locked.is_err() {
            fstart_log::error!("rt8894: may be left unlocked");
        }
        let (old, new) = result?;
        if new != old {
            fstart_log::info!("rt8894: {:#x}: {:#x} -> {:#x}", register, old, new);
        }
        locked
    }

    /// The old and the new value of `register`.
    fn exchange(
        &mut self,
        register: u8,
        new: impl FnOnce(u8) -> u8,
    ) -> Result<(u8, u8), ServiceError> {
        let old = self.bus.read_byte(self.address, register)?;
        let new = new(old);
        if new != old {
            self.bus.write_byte(self.address, register, new)?;
            if self.bus.read_byte(self.address, register)? != new {
                return Err(ServiceError::HardwareError);
            }
        }
        Ok((old, new))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Chip;

    /// `(register, before, after)` of a chip that is only registers, after a
    /// boot of MSI's E7B90AMS.1G0 in femu.
    const MSI: [(u8, u8, u8); 15] = [
        (0x00, 0x91, 0x00),
        (0x03, 0x01, 0x00),
        (0x04, 0x25, 0x2a),
        (0x0a, 0x03, 0x00),
        (0x0b, 0x29, 0x28),
        (0x11, 0x07, 0x00),
        (0x13, 0x51, 0x00),
        (0x20, 0x31, 0x00),
        (0x23, 0xa1, 0x00),
        (0x24, 0xc5, 0xca),
        (0x2a, 0xa3, 0xa0),
        (0x2b, 0xc9, 0xc8),
        (0x30, 0x81, 0x00),
        (0x32, 0xcb, 0x00),
        (0x50, 0x21, 0x27),
    ];

    #[test]
    fn leaves_what_msi_leaves() {
        let mut chip = Chip::new(0x20, &MSI.map(|(register, before, _)| (register, before)));
        set_defaults(&mut chip, 0x20).unwrap();
        for (register, _, after) in MSI {
            assert_eq!(chip.registers[&register], after, "{register:#x}");
        }
        assert_eq!(chip.registers[&LOCK], LOCKED);
        // Already set up: the lock is all that is written.
        chip.writes.clear();
        set_defaults(&mut chip, 0x20).unwrap();
        assert!(chip.writes.iter().all(|&(register, _)| register == LOCK));
    }

    #[test]
    fn a_failure_ends_the_setup_locked() {
        // 0Ah can't be read.
        let mut chip = Chip::new(0x20, &[(0x0b, 0x03), (0x50, 0)]);
        assert_eq!(set_defaults(&mut chip, 0x20), Err(ServiceError::IoError));
        assert_eq!(chip.registers[&0x0b], 0);
        assert_eq!(chip.registers[&0x50], 0);
        assert_eq!(chip.registers[&LOCK], LOCKED);
    }

    /// The chip stops answering at an unlock, which it may have taken, or at
    /// a lock: a bus error, not an absent chip, and no register is written
    /// after it.
    #[test]
    fn a_chip_that_stops_answering_is_a_bus_error() {
        for (value, before, first) in [(UNLOCKED, 0, None), (LOCKED, 1, Some((0x0b, 0x28)))] {
            let mut chip = Chip::new(0x20, &MSI.map(|(register, before, _)| (register, before)));
            chip.stops_at = Some((LOCK, value, before));
            assert_eq!(set_defaults(&mut chip, 0x20), Err(ServiceError::IoError));
            let registers = chip
                .writes
                .iter()
                .filter(|&&(register, _)| register != LOCK);
            assert_eq!(registers.copied().next(), first);
            assert!(chip.writes.iter().filter(|&&(r, _)| r != LOCK).count() <= 1);
        }
    }

    #[test]
    fn an_absent_controller_is_no_device() {
        let mut chip = Chip::new(0x40, &[]);
        assert_eq!(set_defaults(&mut chip, 0x20), Err(ServiceError::NoDevice));
        assert!(chip.writes.is_empty());
    }
}
