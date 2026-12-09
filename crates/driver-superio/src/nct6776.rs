// SPDX-License-Identifier: MIT OR Apache-2.0
//! Nuvoton NCT6776F/NCT6776D resources, multifunction pins, GPIO banks, ACPI
//! power policy and hardware-monitor resources.
//!
//! Registers follow the NCT6776F/NCT6776D datasheet v1.2, chapters 23 and 24.
//! Logical device numbers and the virtual GPIO activation bits match coreboot
//! `superio/nuvoton/nct6776`. Linux `nct6775` identifies the family by the
//! chip ID with the low three bits masked.

use crate::{IoResource, IrqResource, SuperIo, SuperIoChip, SuperIoConfig};
use fstart_core::services::device::DeviceError;
use tock_registers::{
    fields::FieldValue,
    interfaces::{ReadWriteable, Writeable},
    register_bitfields,
};

pub const FDC_LDN: u8 = 0x00;
pub const ACPI_LDN: u8 = 0x0a;
pub const HWM_LDN: u8 = 0x0b;
pub const CIR_WAKEUP_LDN: u8 = 0x0e;
pub const DEEP_SLEEP_LDN: u8 = 0x16;
pub const GPIOA_LDN: u8 = 0x17;

register_bitfields![u8,
    /// CR1B, multifunction selection (VSB, reset by RSMRST#).
    pub CR1B [
        PIN37 OFFSET(7) NUMBITS(1) [
            ResetConO = 0,
            Gp47 = 1
        ],
        /// Pins 39/40 when LPT_EN is clear.
        PIN39_40 OFFSET(6) NUMBITS(1) [
            Gpio = 0,
            Led = 1
        ],
        PIN53 OFFSET(5) NUMBITS(1) [
            Gp57 = 0,
            VidRst = 1
        ],
        /// Pin 95: CIRRX, else CR27[3] selects GP24 or IRRX1.
        PIN95_CIRRX OFFSET(4) NUMBITS(1) [],
        PIN62 OFFSET(3) NUMBITS(1) [
            Gp40 = 0,
            SlpS5Latch = 1
        ],
        /// Pin 51 when LPT_EN is clear.
        PIN51 OFFSET(1) NUMBITS(2) [
            Msda = 0,
            Sda = 1,
            Beep = 2,
            Gp42 = 3
        ],
        /// Pins 75/76: MSCL/MSDA, else CR1A selects SCL/SDA or GP93/92.
        PIN75_76_MOUSE_SMBUS OFFSET(0) NUMBITS(1) []
    ],
    /// CR24, global option (VCC, reset by LRESET#).
    pub CR24 [
        /// Pins 2..14: floppy controller, else GPIO0/fan/HDD-LED functions.
        FDC_PINS OFFSET(6) NUMBITS(1) [
            Alternate = 0,
            Fdc = 1
        ],
        AUXFANOUT OFFSET(5) NUMBITS(1) [
            PushPull = 0,
            OpenDrain = 1
        ],
        SYSFANOUT OFFSET(4) NUMBITS(1) [
            OpenDrain = 0,
            PushPull = 1
        ],
        CPUFANOUT OFFSET(3) NUMBITS(1) [
            OpenDrain = 0,
            PushPull = 1
        ],
        PIN128 OFFSET(2) NUMBITS(1) [
            Ovt = 0,
            Smi = 1
        ],
        PNPCVS OFFSET(0) NUMBITS(1) []
    ],
    /// CR27, global option (VSB, reset by RSMRST#).
    pub CR27 [
        /// Pins 88..93: GP70..75, else VID outputs or Intel DSW signals.
        PIN88_93_GPIO OFFSET(7) NUMBITS(1) [],
        /// Pins 86/87: GP77/76, else VID outputs or AMD power enables.
        PIN86_87_GPIO OFFSET(6) NUMBITS(1) [],
        PIN38 OFFSET(5) NUMBITS(1) [
            Gp46 = 0,
            CirRxWb = 1
        ],
        /// Pins 41..50 when LPT_EN is clear.
        PIN41_50 OFFSET(4) NUMBITS(1) [
            Led = 0,
            Gpio = 1
        ],
        IR1 OFFSET(3) NUMBITS(1) [],
        IR2 OFFSET(2) NUMBITS(1) [],
        LV_DETECT_L OFFSET(1) NUMBITS(1) [],
        PIN55_CIRTX3 OFFSET(0) NUMBITS(1) []
    ],
    /// CR2A, multifunction selection (VSB, reset by RSMRST#).
    pub CR2A [
        PIN29_36 OFFSET(7) NUMBITS(1) [
            ComA = 0,
            Gpio8 = 1
        ],
        PIN116_123_VIDI OFFSET(6) NUMBITS(1) [],
        PIN116_123_GPIO1 OFFSET(5) NUMBITS(1) [],
        PIN96_CIRTX1 OFFSET(3) NUMBITS(1) [],
        OVT_SHUTDOWN OFFSET(2) NUMBITS(1) [],
        PIN56_57 OFFSET(1) NUMBITS(1) [
            Mouse = 0,
            Gpio = 1
        ],
        PIN58_59 OFFSET(0) NUMBITS(1) [
            Keyboard = 0,
            Gpio = 1
        ]
    ],
    /// CR2C, multifunction selection (VSB, reset by RSMRST#).
    pub CR2C [
        PIN98 OFFSET(7) NUMBITS(1) [
            Gp27 = 0,
            AuxFanOut = 1
        ],
        PIN71 OFFSET(5) NUMBITS(2) [
            VsbSw = 0,
            Gp50 = 1,
            LatchBkfdCut = 2
        ],
        PIN113_115 OFFSET(0) NUMBITS(1) [
            GpA0Peci = 0,
            Tsi = 1
        ]
    ],
    /// CR2F, writable strapping results (bits 5..2 VSB, 1..0 VCC).
    pub CR2F [
        AMDPWR_EN OFFSET(5) NUMBITS(1) [],
        TEST_MODE2 OFFSET(4) NUMBITS(1) [],
        DSW_EN OFFSET(3) NUMBITS(1) [],
        TEST_MODE1 OFFSET(2) NUMBITS(1) [],
        LPT_EN OFFSET(1) NUMBITS(1) [],
        CLK_24M_48M_SEL OFFSET(0) NUMBITS(1) []
    ],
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
        VSBSW_EN OFFSET(4) NUMBITS(1) [],
        KB_WAKE_ANY_KEY OFFSET(3) NUMBITS(1) [],
        WAKE_HUNT OFFSET(2) NUMBITS(1) []
    ],
    /// ACPI LDN CRE6 (VRTC). Bit 6 is the read-only SKTOCC# status.
    pub ACPI_E6 [
        ENMDAT_UP OFFSET(7) NUMBITS(1) [],
        CASEOPEN0_CLEAR OFFSET(5) NUMBITS(1) [],
        LAST_STATE OFFSET(4) NUMBITS(1) [
            On = 0,
            Off = 1
        ],
        PWROK_DELAY OFFSET(1) NUMBITS(3) [
            Ms300To600 = 0,
            Ms330To670 = 1,
            Ms390To730 = 2,
            Ms520To860 = 3,
            Ms200To300 = 4,
            Ms230To370 = 5,
            Ms290To430 = 6,
            Ms420To560 = 7
        ],
        PWROK_TRIGGER OFFSET(0) NUMBITS(1) []
    ],
    /// ACPI LDN CRF0 (VRTC), pin 70 function.
    pub ACPI_F0 [
        PIN70 OFFSET(5) NUMBITS(3) [
            DeepS5 = 0,
            VsbSw = 1,
            LatchBkfdCut = 2,
            AtxPgdo = 3,
            Pwrok = 4
        ]
    ],
    /// HWM LDN CR30: activation and AUXFANIN tachometer sources.
    pub HWM_30 [
        AUXFANIN0 OFFSET(7) NUMBITS(1) [
            Pin3 = 0,
            Gp70 = 1
        ],
        AUXFANIN1 OFFSET(6) NUMBITS(1) [
            Pin4 = 0,
            Gp72 = 1
        ],
        AUXFANIN2 OFFSET(5) NUMBITS(1) [
            Pin5 = 0,
            Gp73 = 1
        ],
        ACTIVE OFFSET(0) NUMBITS(1) []
    ],
    /// HWM LDN CRF7: front-panel green LED.
    pub HWM_F7 [
        AUTO OFFSET(7) NUMBITS(1) [],
        KEEP_IN_SLEEP OFFSET(6) NUMBITS(1) [],
        ACTIVE_HIGH OFFSET(5) NUMBITS(1) [],
        BLINK OFFSET(0) NUMBITS(4) [
            HighZ = 0,
            Low = 7
        ]
    ],
    /// Deep-sleep LDN CR30 (VRTC).
    pub DSLP_30 [
        DEEP_S3 OFFSET(1) NUMBITS(1) [],
        DEEP_S5 OFFSET(0) NUMBITS(1) []
    ],
];

pub struct Nct6776Chip;
impl SuperIoChip for Nct6776Chip {
    const ENTER_SEQ: &'static [u8] = &[0x87, 0x87];
    const EXIT_REG: u8 = 0;
    const EXIT_VAL: u8 = 0;
    const EXIT_RAW: Option<u8> = Some(0xaa);
    const CHIP_ID: u16 = 0xc330;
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
pub type Nct6776 = SuperIo<Nct6776Chip>;

/// The board's multifunction pin routing and strap overrides, written whole.
#[derive(Clone, Copy)]
pub struct PinMux {
    pub cr1b: FieldValue<u8, CR1B::Register>,
    pub cr24: FieldValue<u8, CR24::Register>,
    pub cr27: FieldValue<u8, CR27::Register>,
    pub cr2a: FieldValue<u8, CR2A::Register>,
    pub cr2c: FieldValue<u8, CR2C::Register>,
    pub cr2f: FieldValue<u8, CR2F::Register>,
}

/// A GPIO bank and its virtual activation bit (§24.8–24.10, §24.18).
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
    Gpio9,
    GpioA,
}

impl GpioBank {
    /// `(ldn, CR30 bit)` that activates the bank.
    const fn activation(self) -> (u8, u8) {
        match self {
            Self::Gpio0 => (8, 1),
            Self::GpioA => (8, 2),
            Self::Gpio1 => (9, 1),
            Self::Gpio2 => (9, 2),
            Self::Gpio3 => (9, 3),
            Self::Gpio4 => (9, 4),
            Self::Gpio5 => (9, 5),
            Self::Gpio6 => (9, 6),
            Self::Gpio7 => (9, 7),
            Self::Gpio8 => (7, 0),
            Self::Gpio9 => (7, 1),
        }
    }

    /// `(ldn, I/O register)`; the data register follows it.
    const fn io_register(self) -> (u8, u8) {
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
            Self::Gpio9 => (7, 0xe8),
            Self::GpioA => (GPIOA_LDN, 0xe0),
        }
    }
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

/// ACPI LDN policy.
#[derive(Clone, Copy)]
pub struct AcpiConfig {
    pub after_power_failure: AfterPowerFailure,
    /// Any PS/2 key powers the board on through PSOUT#, from S3 and, with no
    /// S5 SMI hook to clear it, from soft-off.
    pub keyboard_wake: bool,
    pub pwrok_delay: FieldValue<u8, ACPI_E6::Register>,
    pub pin70: FieldValue<u8, ACPI_F0::Register>,
}

/// Functions [`SuperIoConfig`] does not cover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Function {
    Fdc,
    CirWakeup,
    /// `DSLP CR30[0]`: Deep S5 on SLP_S5#.
    DeepS5,
    /// LDN 8 `CR30[0]`: watchdog timer 1.
    Watchdog,
    /// LDN 8 `CR30[3]`: the GPIO I/O-base decode.
    GpioBaseDecode,
}

/// HWM LDN resources and front-panel LED state.
#[derive(Clone, Copy)]
pub struct HwmConfig {
    pub base: u16,
    pub fan_sources: FieldValue<u8, HWM_30::Register>,
    pub green_led: FieldValue<u8, HWM_F7::Register>,
}

impl Nct6776 {
    fn require_chip(&self) -> Result<(), DeviceError> {
        let id = self.read_chip_id();
        if !Nct6776Chip::matches_chip_id(id) {
            fstart_log::error!("NCT6776: unexpected chip ID {:#06x}", id);
            return Err(DeviceError::InitFailed);
        }
        Ok(())
    }

    fn session(&mut self, f: impl FnOnce(&Self)) -> Result<(), DeviceError> {
        self.enter_config();
        let result = self.require_chip().map(|()| f(self));
        self.exit_config();
        result
    }

    /// Write the board's pin routing in register order, as the bootblock must
    /// before any routed function is used.
    pub fn configure_pins(&mut self, pins: &PinMux) -> Result<(), DeviceError> {
        self.session(|s| {
            s.register::<CR1B::Register>(0x1b).write(pins.cr1b);
            s.register::<CR24::Register>(0x24).write(pins.cr24);
            s.register::<CR27::Register>(0x27).write(pins.cr27);
            s.register::<CR2A::Register>(0x2a).write(pins.cr2a);
            s.register::<CR2C::Register>(0x2c).write(pins.cr2c);
            s.register::<CR2F::Register>(0x2f).write(pins.cr2f);
        })
    }

    /// Activate or deactivate each listed bank, then program its pins.
    pub fn configure_gpio(
        &mut self,
        banks: &[(GpioBank, GpioBankConfig)],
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

    /// Keyboard wake on any key, the AC-loss policy and pin 70 (coreboot
    /// `nuvoton_common_init` and the board's ACPI LDN resources).
    pub fn configure_acpi(&mut self, config: &AcpiConfig) -> Result<(), DeviceError> {
        let power_loss = match config.after_power_failure {
            AfterPowerFailure::Off => ACPI_E4::POWER_LOSS::AlwaysOff,
            AfterPowerFailure::On => ACPI_E4::POWER_LOSS::AlwaysOn,
            AfterPowerFailure::PreviousState => ACPI_E4::POWER_LOSS::PreviousState,
        };
        self.session(|s| {
            s.logical_device(ACPI_LDN);
            s.register::<ACPI_E6::Register>(0xe6)
                .write(config.pwrok_delay + ACPI_E6::LAST_STATE::On);
            s.register::<ACPI_F0::Register>(0xf0).write(config.pin70);
            // Any character wakes when keyboard wake is on (CRE0[0]).
            s.register::<ACPI_E0::Register>(0xe0).modify(
                ACPI_E0::KB_WAKE.val(config.keyboard_wake.into()) + ACPI_E0::KB_ANY_CHARACTER::SET,
            );
            s.register::<ACPI_E4::Register>(0xe4)
                .modify(power_loss + ACPI_E4::KB_WAKE_ANY_KEY.val(config.keyboard_wake.into()));
        })
    }

    /// Allocate the HWM window without an IRQ and set its fan and LED pins.
    pub fn configure_hwm(&mut self, config: &HwmConfig) -> Result<(), DeviceError> {
        // CR60/61: a two-byte aligned base in 0x100..=0xffe.
        if config.base < 0x100 || config.base & !0x0ffe != 0 {
            return Err(DeviceError::ConfigError);
        }
        self.session(|s| {
            let mut device = s.logical_device(HWM_LDN);
            device.set_io_base(IoResource::Primary(config.base));
            device.set_irq(IrqResource::Primary(0));
            s.register::<HWM_F7::Register>(0xf7).write(config.green_led);
            s.register::<HWM_30::Register>(0x30)
                .write(config.fan_sources + HWM_30::ACTIVE::SET);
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

    /// Turn off functions outside the generic inventory.
    pub fn disable(&mut self, functions: &[Function]) -> Result<(), DeviceError> {
        self.session(|s| {
            for function in functions {
                match function {
                    Function::Fdc => s.logical_device(FDC_LDN).set_enabled(false),
                    Function::CirWakeup => s.logical_device(CIR_WAKEUP_LDN).set_enabled(false),
                    Function::Watchdog => s.logical_device(8).set_activation_bit(0, false),
                    Function::GpioBaseDecode => s.logical_device(8).set_activation_bit(3, false),
                    Function::DeepS5 => {
                        s.logical_device(DEEP_SLEEP_LDN);
                        s.register::<DSLP_30::Register>(0x30)
                            .modify(DSLP_30::DEEP_S5::CLEAR);
                    }
                }
            }
        })
    }
}
