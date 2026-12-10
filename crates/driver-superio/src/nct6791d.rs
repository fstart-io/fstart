// SPDX-License-Identifier: MIT OR Apache-2.0
//! Nuvoton NCT6791D resources, GPIO banks, ACPI power controls, hardware
//! monitor window and deep-sleep options.
//!
//! Registers follow the NCT6791D datasheet v1.11, chapter 21. Logical device
//! numbers and the virtual GPIO activation bits match coreboot
//! `superio/nuvoton/nct6791d`. The datasheet prints the NCT6779D's ID
//! (C562h); the part reports C803h, as superiotool and Linux `nct6775`
//! (`0xc800` under mask `0xfff8`) have it.

use crate::{IoResource, IrqResource, SuperIo, SuperIoChip, SuperIoConfig};
use fstart_core::services::device::DeviceError;
use tock_registers::{
    fields::FieldValue,
    interfaces::{ReadWriteable, Writeable},
    register_bitfields,
};

pub use crate::nuvoton::{
    ACPI_E0, ACPI_E4, ACPI_LDN, AfterPowerFailure, GpioBankConfig, HWM_LDN, NuvotonChip,
};

pub const CIR_WAKEUP_LDN: u8 = 0x0e;
pub const DEEP_SLEEP_LDN: u8 = 0x16;

register_bitfields![u8,
    /// ACPI LDN CRE6 (VRTC). Bit 6 is the read-only SKTOCC# status.
    pub ACPI_E6 [
        ENMDAT_UP OFFSET(7) NUMBITS(1) [],
        CASEOPEN0_CLEAR OFFSET(5) NUMBITS(1) [],
        LAST_STATE OFFSET(4) NUMBITS(1) [
            On = 0,
            Off = 1
        ],
        PWROK_DELAY OFFSET(1) NUMBITS(3) [
            Ms50 = 0,
            Ms100 = 1,
            Ms150 = 2,
            Ms200 = 3,
            Ms250 = 4,
            Ms300 = 5,
            Ms500 = 6,
            Ms700 = 7
        ],
        PWROK_TRIGGER OFFSET(0) NUMBITS(1) []
    ],
    /// ACPI LDN CRE7 (VRTC).
    pub ACPI_E7 [
        ENKD3 OFFSET(7) NUMBITS(1) [],
        ENKD2 OFFSET(6) NUMBITS(1) [],
        ENWIN98KEY OFFSET(5) NUMBITS(1) [],
        /// Pulse PSOUT# for 0.5 s on AC return when CRE4 says power on.
        EN_ONPSOUT OFFSET(4) NUMBITS(1) [],
        WDT1_RESET_BY_PWROK OFFSET(3) NUMBITS(1) [],
        SKTOCC_CLEAR OFFSET(1) NUMBITS(1) [],
        /// Reset the hardware monitor with LRESET# instead of PWROK.
        HWM_RESET_BY_LRESET OFFSET(0) NUMBITS(1) []
    ],
    /// ACPI LDN CREDh (VSB).
    pub ACPI_ED [
        HWM_RESET_BY_PWROK OFFSET(3) NUMBITS(1) [],
        /// RSMRST# also follows the Deep S5 control.
        RSMRST_WITH_DEEP_S5 OFFSET(0) NUMBITS(1) []
    ],
    /// ACPI LDN CRF2 (VSB).
    pub ACPI_F2 [
        BLOCK_SLP_S3_TO_PSON OFFSET(5) NUMBITS(1) [],
        RSTOUT2 OFFSET(4) NUMBITS(1) [],
        RSTOUT1 OFFSET(3) NUMBITS(1) [],
        RSTOUT0 OFFSET(2) NUMBITS(1) [],
        EN_PME OFFSET(0) NUMBITS(1) []
    ],
    /// HWM LDN CR30.
    pub HWM_30 [
        ACTIVE OFFSET(0) NUMBITS(1) []
    ],
    /// Deep-sleep LDN CR30 (VRTC).
    pub DSLP_30 [
        DIS_SLPSUS_PULLUP OFFSET(7) NUMBITS(1) [],
        RSMRST_FROM_PCHVSB OFFSET(6) NUMBITS(1) [],
        /// SUS_WARN_5VDUAL follows the DSW sequence in Deep S3.
        DEEP_S3_OPT OFFSET(5) NUMBITS(1) [],
        DSW_WAKE_OPT OFFSET(4) NUMBITS(1) [],
        PCH_DSW OFFSET(3) NUMBITS(1) [],
        DEEP_S3 OFFSET(1) NUMBITS(1) [],
        DEEP_S5 OFFSET(0) NUMBITS(1) []
    ],
];

pub struct Nct6791dChip;
impl SuperIoChip for Nct6791dChip {
    const ENTER_SEQ: &'static [u8] = &[0x87, 0x87];
    const EXIT_REG: u8 = 0;
    const EXIT_VAL: u8 = 0;
    const EXIT_RAW: Option<u8> = Some(0xaa);
    const CHIP_ID: u16 = 0xc800;
    const CHIP_ID_MASK: u16 = 0xfff8;
    const COM1_LDN: Option<u8> = Some(2);
    const COM2_LDN: Option<u8> = Some(3);
    const KBC_LDN: Option<u8> = Some(5);
    const MOUSE_LDN: Option<u8> = Some(5);
    const MOUSE_IRQ_SECONDARY: bool = true;
    // The HWM has one base and no second EC window.
    const EC_LDN: Option<u8> = None;
    // GPIO banks use virtual activation bits; see [`GpioBank`].
    const GPIO_LDN: Option<u8> = None;
    const CIR_LDN: Option<u8> = Some(6);
    const PARALLEL_LDN: Option<u8> = Some(1);

    fn validate_config(config: &SuperIoConfig) -> Result<(), DeviceError> {
        if config.env_controller.is_some() || config.gpio.is_some() {
            return Err(DeviceError::ConfigError);
        }
        for base in [
            config.com1.map(|c| c.io_base),
            config.com2.map(|c| c.io_base),
            config.parallel.map(|c| c.io_base),
            config.cir.map(|c| c.io_base),
        ]
        .into_iter()
        .flatten()
        {
            if base == 0 || base & !0x0ff8 != 0 {
                return Err(DeviceError::ConfigError);
            }
        }
        if let Some(kbc) = config.keyboard {
            for base in [kbc.io_base, kbc.io_ext] {
                if base == 0 || base & !0x0fff != 0 {
                    return Err(DeviceError::ConfigError);
                }
            }
        }
        Ok(())
    }
}

/// GPIO banks and their virtual activation bits (§21.7–21.9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpioBank {
    Gpio0,
    Gpio1,
    Gpio2,
    Gpio3,
    Gpio4,
    Gpio5,
    Gpio6,
    Gpio7,
    Gpio8,
}

impl crate::nuvoton::GpioBank for GpioBank {
    fn activation(self) -> (u8, u8) {
        match self {
            Self::Gpio0 => (8, 1),
            Self::Gpio1 => (8, 7),
            Self::Gpio2 => (9, 0),
            Self::Gpio3 => (9, 1),
            Self::Gpio4 => (9, 2),
            Self::Gpio5 => (9, 3),
            Self::Gpio6 => (7, 0),
            Self::Gpio7 => (7, 1),
            Self::Gpio8 => (7, 2),
        }
    }

    fn io_register(self) -> (u8, u8) {
        match self {
            Self::Gpio0 => (8, 0xe0),
            Self::Gpio1 => (8, 0xf0),
            Self::Gpio2 => (9, 0xe0),
            Self::Gpio3 => (9, 0xe4),
            Self::Gpio4 => (9, 0xf0),
            Self::Gpio5 => (9, 0xf4),
            Self::Gpio6 => (7, 0xf4),
            Self::Gpio7 => (7, 0xe0),
            Self::Gpio8 => (7, 0xe4),
        }
    }
}

impl NuvotonChip for Nct6791dChip {
    type Bank = GpioBank;
    const NAME: &'static str = "NCT6791D";
}
pub type Nct6791d = SuperIo<Nct6791dChip>;

/// ACPI LDN policy: AC loss, S3 DRAM power, PS/2 wake and the reset and
/// power-good controls the board sets.
#[derive(Clone, Copy)]
pub struct AcpiConfig {
    pub after_power_failure: AfterPowerFailure,
    /// Feed the DIMMs from 3VSB in S3 (`CRE4[4]`).
    pub s3_dram_power: bool,
    pub keyboard_wake: bool,
    pub pwrok_delay: FieldValue<u8, ACPI_E6::Register>,
    pub e7: FieldValue<u8, ACPI_E7::Register>,
    pub ed: FieldValue<u8, ACPI_ED::Register>,
    pub f2: FieldValue<u8, ACPI_F2::Register>,
}

/// Functions [`SuperIoConfig`] does not cover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Function {
    CirWakeup,
    /// LDN 8 `CR30[0]`.
    Watchdog,
    /// LDN 8 `CR30[3]`: the GPIO I/O-base decode.
    GpioBaseDecode,
    /// LDN 8 `CR30[4]`.
    WatchdogMem,
}

impl Nct6791d {
    /// The ACPI LDN: AC-loss policy, 3VSBSW#, PS/2 any-key wake, PWROK delay
    /// with the last state "on", and the board's reset and PME controls
    /// (CRE7, CREDh, CRF2 modified: reserved bits keep their values).
    pub fn configure_acpi(&mut self, config: &AcpiConfig) -> Result<(), DeviceError> {
        self.session(|s| {
            s.logical_device(ACPI_LDN);
            s.register::<ACPI_E4::Register>(0xe4).modify(
                config.after_power_failure.field()
                    + ACPI_E4::VSBSW_EN.val(config.s3_dram_power.into())
                    + ACPI_E4::KB_WAKE_ANY_KEY.val(config.keyboard_wake.into()),
            );
            // Any character wakes when keyboard wake is on (CRE0[0], VRTC:
            // an earlier firmware may have left password mode).
            s.register::<ACPI_E0::Register>(0xe0).modify(
                ACPI_E0::KB_WAKE.val(config.keyboard_wake.into()) + ACPI_E0::KB_ANY_CHARACTER::SET,
            );
            s.register::<ACPI_E6::Register>(0xe6)
                .write(config.pwrok_delay + ACPI_E6::LAST_STATE::On);
            s.register::<ACPI_E7::Register>(0xe7).modify(config.e7);
            s.register::<ACPI_ED::Register>(0xed).modify(config.ed);
            s.register::<ACPI_F2::Register>(0xf2).modify(config.f2);
        })
    }

    /// Allocate the hardware-monitor window without an IRQ and activate it.
    pub fn configure_hwm(&mut self, base: u16) -> Result<(), DeviceError> {
        // CR60/61: a two-byte aligned base in 0x100..=0xffe.
        if base < 0x100 || base & !0x0ffe != 0 {
            return Err(DeviceError::ConfigError);
        }
        self.session(|s| {
            let mut device = s.logical_device(HWM_LDN);
            device.set_io_base(IoResource::Primary(base));
            device.set_io_base(IoResource::Secondary(0));
            device.set_irq(IrqResource::Primary(0));
            s.register::<HWM_30::Register>(0x30)
                .modify(HWM_30::ACTIVE::SET);
        })
    }

    /// Write the deep-sleep options (LDN 0x16 CR30) whole.
    pub fn configure_deep_sleep(
        &mut self,
        options: FieldValue<u8, DSLP_30::Register>,
    ) -> Result<(), DeviceError> {
        self.session(|s| {
            s.logical_device(DEEP_SLEEP_LDN);
            s.register::<DSLP_30::Register>(0x30).write(options);
        })
    }

    /// Turn off functions outside the generic inventory.
    pub fn disable(&mut self, functions: &[Function]) -> Result<(), DeviceError> {
        self.session(|s| {
            for function in functions {
                match function {
                    Function::CirWakeup => s.logical_device(CIR_WAKEUP_LDN).set_enabled(false),
                    Function::Watchdog => s.logical_device(8).set_activation_bit(0, false),
                    Function::GpioBaseDecode => s.logical_device(8).set_activation_bit(3, false),
                    Function::WatchdogMem => s.logical_device(8).set_activation_bit(4, false),
                }
            }
        })
    }
}
