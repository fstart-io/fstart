// SPDX-License-Identifier: MIT OR Apache-2.0
//! Nuvoton NCT6776 wiring (coreboot `bootblock.c` and the devicetree's
//! `superio/nuvoton/nct6776` chip).

use fstart_core::services::device::DeviceError;
use fstart_driver_superio::{
    KbcConfig, MouseConfig, SuperIoConfig,
    nct6776::{
        ACPI_E6, ACPI_F0, AcpiConfig, AfterPowerFailure, CR1B, CR2A, CR2C, CR2F, CR24, CR27,
        Function, GpioBank::*, GpioBankConfig::*, HWM_30, HWM_F7, HwmConfig, Nct6776, PinMux,
    },
};

/// PS/2 keyboard and mouse on the combined back-panel port. No UART is
/// wired: COM A's pins carry GPIO8.
pub fn superio_config() -> SuperIoConfig {
    SuperIoConfig {
        keyboard: Some(KbcConfig {
            io_base: 0x60,
            io_ext: 0x64,
            irq: 1,
            enable_keyboard_irq: true,
        }),
        mouse: Some(MouseConfig { irq: 12 }),
        acpi_name: Some(fstart_core::hstr("SIO0")),
        ..SuperIoConfig::default()
    }
}

/// coreboot `mainboard_config_superio`: 1B=48 24=5C 27=D0 2A=E0 2C=80 2F=01.
pub fn pin_mux() -> PinMux {
    PinMux {
        cr1b: CR1B::PIN39_40::Led + CR1B::PIN62::SlpS5Latch + CR1B::PIN51::Msda,
        cr24: CR24::FDC_PINS::Fdc
            + CR24::AUXFANOUT::PushPull
            + CR24::SYSFANOUT::PushPull
            + CR24::CPUFANOUT::PushPull
            + CR24::PIN128::Smi,
        cr27: CR27::PIN88_93_GPIO::SET + CR27::PIN86_87_GPIO::SET + CR27::PIN41_50::Gpio,
        cr2a: CR2A::PIN29_36::Gpio8
            + CR2A::PIN116_123_VIDI::SET
            + CR2A::PIN116_123_GPIO1::SET
            + CR2A::PIN56_57::Mouse
            + CR2A::PIN58_59::Keyboard,
        cr2c: CR2C::PIN98::AuxFanOut + CR2C::PIN71::VsbSw + CR2C::PIN113_115::GpA0Peci,
        cr2f: CR2F::CLK_24M_48M_SEL::SET,
    }
}

fn sio() -> Result<Nct6776, DeviceError> {
    Nct6776::new_at_base(superio_config(), crate::SUPERIO_PNP_BASE)
}

/// Bootblock: route the multifunction pins.
pub fn setup_early() -> Result<(), DeviceError> {
    sio()?.configure_pins(&pin_mux())
}

/// Ramstage: logical devices as the vendor BIOS leaves them with its Setup
/// defaults (coreboot's devicetree where the two agree).
pub fn setup(resume: bool, after_power_failure: AfterPowerFailure) -> Result<(), DeviceError> {
    let mut sio = sio()?.resuming(resume);
    sio.init()?;
    sio.disable_unconfigured_functions()?;
    sio.disable(&[
        Function::Fdc,
        Function::CirWakeup,
        Function::DeepS5,
        Function::Watchdog,
        Function::GpioBaseDecode,
    ])?;
    sio.configure_gpio_banks(&[
        (
            Gpio8,
            Configured {
                inputs: 0xff,
                outputs: None,
            },
        ),
        (Gpio9, Inactive),
        (Gpio0, Inactive),
        // Low enables Over Temperature Protection (vendor HWMINIT, Setup
        // default Enabled).
        (
            GpioA,
            Configured {
                inputs: 0,
                outputs: Some(0),
            },
        ),
        // Vendor PEI table plus HWMINIT: GP10-12 and GP16-17 outputs, GP10
        // high. GP17 low keeps the power and HDD LEDs lit (Good Night LED
        // makes it an input).
        (
            Gpio1,
            Configured {
                inputs: 0x38,
                outputs: Some(0x01),
            },
        ),
        (
            Gpio2,
            Configured {
                inputs: 0xff,
                outputs: None,
            },
        ),
        (Gpio3, Inactive),
        (Gpio4, Inactive),
        // GP57 high: no CPU VCCIN offset; low adds +400 mV (vendor
        // SioScriptPEI, Setup "CPU Input Offset").
        (
            Gpio5,
            Configured {
                inputs: 0x7f,
                outputs: Some(0x80),
            },
        ),
        (Gpio6, Inactive),
        (Gpio7, Active),
    ])?;
    sio.configure_acpi(&AcpiConfig {
        after_power_failure,
        // Vendor default "PS/2 Keyboard Power On: Disabled". coreboot enables
        // it, which with no S5 SMI hook wakes from soft-off on any key.
        keyboard_wake: false,
        pwrok_delay: ACPI_E6::PWROK_DELAY::Ms290To430,
        pin70: ACPI_F0::PIN70::LatchBkfdCut,
    })?;
    sio.configure_hwm(&HwmConfig {
        base: crate::HWM_BASE,
        fan_sources: HWM_30::AUXFANIN0::Gp70 + HWM_30::AUXFANIN1::Gp72 + HWM_30::AUXFANIN2::Gp73,
        // Vendor default "Good Night LED: Auto": the LED follows SLP_S3#/S5#.
        green_led: HWM_F7::AUTO::SET + HWM_F7::BLINK::Low,
    })
}

/// S3-entry SMI: power the DIMMs from 3VSB, as the vendor's SIOSLPSMI does.
pub fn prepare_s3() {
    if let Ok(mut sio) = Nct6776::new_at_base(SuperIoConfig::default(), crate::SUPERIO_PNP_BASE) {
        sio.enable_s3_dram_power();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn pin_mux_matches_coreboot_bootblock() {
        let p = super::pin_mux();
        assert_eq!(
            [
                p.cr1b.value,
                p.cr24.value,
                p.cr27.value,
                p.cr2a.value,
                p.cr2c.value,
                p.cr2f.value
            ],
            [0x48, 0x5c, 0xd0, 0xe0, 0x80, 0x01]
        );
    }
}
