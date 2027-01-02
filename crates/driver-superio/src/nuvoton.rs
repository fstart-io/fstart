// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the Nuvoton NCT677x/NCT679x Super I/Os share: the `87 87`/`AA`
//! configuration keys, GPIO banks behind virtual activation bits, and the
//! ACPI logical device's wake and AC-loss controls (coreboot
//! `superio/nuvoton/common`). Each chip names its banks and its own
//! registers.

use crate::{IoResource, IrqResource, SuperIo, SuperIoChip, generic::ConfigMode};
use fstart_core::services::device::DeviceError;
use tock_registers::{fields::FieldValue, register_bitfields};

pub const ACPI_LDN: u8 = 0x0a;
pub const HWM_LDN: u8 = 0x0b;

register_bitfields![u8,
    /// ACPI LDN CRE0h (8 bits, VRTC).
    pub ACPI_E0 [
        DIS_PSIN OFFSET(7) NUMBITS(1) [],
        KB_WAKE OFFSET(6) NUMBITS(1) [],
        MS_WAKE OFFSET(5) NUMBITS(1) [],
        MSRKEY OFFSET(4) NUMBITS(1) [],
        CIR_WAKE OFFSET(3) NUMBITS(1) [],
        KB_MS_SWAP OFFSET(2) NUMBITS(1) [],
        MSXKEY OFFSET(1) NUMBITS(1) [],
        KB_ANY_CHARACTER OFFSET(0) NUMBITS(1) []
    ],
    /// ACPI LDN CRE4h (8 bits, VRTC).
    pub ACPI_E4 [
        POWER_LOSS OFFSET(5) NUMBITS(2) [
            AlwaysOff = 0,
            AlwaysOn = 1,
            PreviousState = 2,
            UserDefined = 3
        ],
        /// Feed the DIMMs from 3VSB through 3VSBSW# in S3.
        VSBSW_EN OFFSET(4) NUMBITS(1) [],
        KB_WAKE_ANY_KEY OFFSET(3) NUMBITS(1) [],
        WAKE_HUNT OFFSET(2) NUMBITS(1) []
    ],
];

/// A chip's GPIO bank.
pub trait GpioBank: Copy {
    /// `(ldn, CR30 bit)` that activates the bank.
    fn activation(self) -> (u8, u8);
    /// `(ldn, I/O register)`; the data register follows it.
    fn io_register(self) -> (u8, u8);
}

/// A Nuvoton chip and its GPIO banks.
pub trait NuvotonChip: SuperIoChip {
    type Bank: GpioBank;
}

/// One bank's activation and, when active, its direction and output latch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpioBankConfig {
    Inactive,
    /// Activate without touching the direction or data registers.
    Active,
    /// Every pin an input.
    Inputs,
    /// `inputs`: bit set = input. `outputs`: latch for output pins; written
    /// after the direction, because the chip ignores data writes to inputs.
    Configured {
        inputs: u8,
        outputs: u8,
    },
}

/// Power state after AC loss, in the encoding of the ACPI LDN.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AfterPowerFailure {
    Off = 0,
    On = 1,
    PreviousState = 2,
}

impl AfterPowerFailure {
    /// The `power_on_after_fail` option: 0 off, 1 on, otherwise the state
    /// before the loss.
    pub const fn from_option(power_on_after_fail: u8) -> Self {
        match power_on_after_fail {
            0 => Self::Off,
            1 => Self::On,
            _ => Self::PreviousState,
        }
    }

    /// `CRE4[6:5]`.
    pub(crate) fn field(self) -> FieldValue<u8, ACPI_E4::Register> {
        ACPI_E4::POWER_LOSS.val(self as u8)
    }
}

/// The PS/2 wake sources. CRE0 is battery-backed, so this also clears those
/// an earlier firmware may have left on. Any character wakes when `keyboard`
/// is on.
pub(crate) fn ps2_wake(keyboard: bool) -> FieldValue<u8, ACPI_E0::Register> {
    ACPI_E0::DIS_PSIN::CLEAR
        + ACPI_E0::KB_WAKE.val(keyboard.into())
        + ACPI_E0::MS_WAKE::CLEAR
        + ACPI_E0::MSRKEY::CLEAR
        + ACPI_E0::MSXKEY::CLEAR
        + ACPI_E0::KB_ANY_CHARACTER::SET
}

impl<C: NuvotonChip> SuperIo<C> {
    /// Enter configuration mode and check the chip ID.
    pub(crate) fn session(&self) -> Result<ConfigMode<'_, C>, DeviceError> {
        let session = self.config_mode();
        session.require_chip()?;
        Ok(session)
    }

    /// Activate or deactivate each listed bank, then program its pins.
    /// (Named apart from the ITE `configure_gpio`, which the same generic
    /// `SuperIo` carries.)
    pub fn configure_gpio_banks(
        &self,
        banks: &[(C::Bank, GpioBankConfig)],
    ) -> Result<(), DeviceError> {
        let s = self.session()?;
        for &(bank, config) in banks {
            let (ldn, bit) = bank.activation();
            s.logical_device(ldn)
                .set_activation_bit(bit, config != GpioBankConfig::Inactive);
            let (ldn, io) = bank.io_register();
            match config {
                GpioBankConfig::Inactive | GpioBankConfig::Active => {}
                GpioBankConfig::Inputs => s.logical_device(ldn).write(io, 0xff),
                GpioBankConfig::Configured { inputs, outputs } => {
                    let mut device = s.logical_device(ldn);
                    device.write(io, inputs);
                    device.write(io + 1, outputs);
                }
            }
        }
        Ok(())
    }

    /// Move the hardware-monitor window to `base`, without an IRQ and with
    /// the SB-TSI window unused. The device is left selected and disabled.
    pub(crate) fn relocate_hwm(&self, base: u16) -> Result<ConfigMode<'_, C>, DeviceError> {
        // CR60/61: a two-byte aligned base in 0x100..=0xffe.
        if base < 0x100 || base & !0x0ffe != 0 {
            return Err(DeviceError::ConfigError);
        }
        let s = self.session()?;
        let mut device = s.logical_device(HWM_LDN);
        // CR30[0] decodes both windows.
        device.set_enabled(false);
        device.set_io_base(IoResource::Primary(base));
        device.set_io_base(IoResource::Secondary(0));
        device.set_irq(IrqResource::Primary(0));
        drop(device);
        Ok(s)
    }
}
