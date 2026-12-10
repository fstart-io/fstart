// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the Nuvoton NCT677x/NCT679x Super I/Os share: the `87 87`/`AA`
//! configuration keys, GPIO banks behind virtual activation bits, and the
//! ACPI logical device's wake and AC-loss controls (coreboot
//! `superio/nuvoton/common`). Each chip names its banks and its own
//! registers.

use crate::{SuperIo, SuperIoChip};
use fstart_core::services::device::DeviceError;
use tock_registers::{interfaces::ReadWriteable, register_bitfields};

pub const ACPI_LDN: u8 = 0x0a;
pub const HWM_LDN: u8 = 0x0b;

register_bitfields![u8,
    /// ACPI LDN CRE0 (VRTC).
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
    /// ACPI LDN CRE4 (VRTC).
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
    const NAME: &'static str;
}

/// One bank's activation and, when active, its direction and output latch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpioBankConfig {
    Inactive,
    /// Activate without touching the direction or data registers.
    Active,
    /// `inputs`: bit set = input. `outputs`: latch for output pins; written
    /// after the direction, because the chip ignores data writes to inputs.
    Configured {
        inputs: u8,
        outputs: Option<u8>,
    },
}

/// Power state after AC loss, `CRE4[6:5]` of the ACPI LDN.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterPowerFailure {
    Off,
    On,
    PreviousState,
}

impl AfterPowerFailure {
    pub(crate) fn field(self) -> tock_registers::fields::FieldValue<u8, ACPI_E4::Register> {
        match self {
            Self::Off => ACPI_E4::POWER_LOSS::AlwaysOff,
            Self::On => ACPI_E4::POWER_LOSS::AlwaysOn,
            Self::PreviousState => ACPI_E4::POWER_LOSS::PreviousState,
        }
    }
}

impl<C: NuvotonChip> SuperIo<C> {
    fn require_chip(&self) -> Result<(), DeviceError> {
        let id = self.read_chip_id();
        if !C::matches_chip_id(id) {
            fstart_log::error!("{}: unexpected chip ID {:#06x}", C::NAME, id);
            return Err(DeviceError::InitFailed);
        }
        Ok(())
    }

    /// Run `f` in one configuration session after checking the chip ID.
    pub(crate) fn session(&mut self, f: impl FnOnce(&Self)) -> Result<(), DeviceError> {
        self.enter_config();
        let result = self.require_chip().map(|()| f(self));
        self.exit_config();
        result
    }

    /// Activate or deactivate each listed bank, then program its pins.
    /// (Named apart from the ITE `configure_gpio`, which the same generic
    /// `SuperIo` carries.)
    pub fn configure_gpio_banks(
        &mut self,
        banks: &[(C::Bank, GpioBankConfig)],
    ) -> Result<(), DeviceError> {
        self.session(|s| {
            for &(bank, config) in banks {
                let (ldn, bit) = bank.activation();
                s.logical_device(ldn)
                    .set_activation_bit(bit, config != GpioBankConfig::Inactive);
                if let GpioBankConfig::Configured { inputs, outputs } = config {
                    let (ldn, io) = bank.io_register();
                    let mut device = s.logical_device(ldn);
                    device.write(io, inputs);
                    if let Some(outputs) = outputs {
                        device.write(io + 1, outputs);
                    }
                }
            }
        })
    }

    /// Switch 3VSB to the DIMMs through 3VSBSW# while in S3 (ACPI LDN
    /// `CRE4[4]`). Write-only, without a chip-ID check or logging, for the
    /// S3-entry SMI.
    pub fn enable_s3_dram_power(&mut self) {
        self.enter_config();
        self.logical_device(ACPI_LDN);
        self.register::<ACPI_E4::Register>(0xe4)
            .modify(ACPI_E4::VSBSW_EN::SET);
        self.exit_config();
    }
}
