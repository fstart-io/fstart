// SPDX-License-Identifier: MIT OR Apache-2.0
//! Nuvoton NCT6791D wiring: the Super I/O state ASUS's firmware leaves, as
//! coreboot's `maximus_vii_impact` devicetree records it.

use fstart_core::services::device::DeviceError;
use fstart_driver_superio::{
    KbcConfig, MouseConfig, SuperIoConfig,
    nct6791d::{
        ACPI_E6, ACPI_E7, ACPI_ED, ACPI_F2, AcpiConfig, AfterPowerFailure, DSLP_30, Function,
        GpioBank::*, GpioBankConfig::*, Nct6791d,
    },
};

/// PS/2 keyboard and mouse on the combined back-panel port. No UART is
/// wired.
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

/// Ramstage: logical devices as the vendor firmware leaves them, apart from
/// what the README lists.
pub fn setup(resume: bool, after_power_failure: AfterPowerFailure) -> Result<(), DeviceError> {
    let mut sio =
        Nct6791d::new_at_base(superio_config(), crate::SUPERIO_PNP_BASE)?.resuming(resume);
    sio.init()?;
    sio.disable_unconfigured_functions()?;
    sio.disable(&[
        Function::CirWakeup,
        Function::Watchdog,
        Function::GpioBaseDecode,
        Function::WatchdogMem,
    ])?;
    sio.configure_gpio_banks(&[
        (Gpio0, Active),
        (Gpio1, Active),
        // GP25 a low output.
        (
            Gpio2,
            Configured {
                inputs: 0xdf,
                outputs: 0xd0,
            },
        ),
        (Gpio3, Active),
        (Gpio4, Active),
        // GP54 a low output.
        (
            Gpio5,
            Configured {
                inputs: 0xef,
                outputs: 0x68,
            },
        ),
        (Gpio6, Inactive),
        (Gpio7, Inactive),
        (Gpio8, Inactive),
    ])?;
    sio.configure_acpi(&AcpiConfig {
        after_power_failure,
        // Keep the DIMMs powered in S3: S3 fails without it. PWROK clears
        // CRE4[4] on every power-up, so this must run on resume too.
        s3_dram_power: true,
        keyboard_wake: false,
        pwrok_delay: ACPI_E6::PWROK_DELAY::Ms300,
        e7: ACPI_E7::EN_ONPSOUT::SET + ACPI_E7::HWM_RESET_BY_LRESET::SET,
        ed: ACPI_ED::RSMRST_WITH_DEEP_S5::SET,
        f2: ACPI_F2::BLOCK_SLP_S3_TO_PSON::CLEAR
            + ACPI_F2::RSTOUT2::SET
            + ACPI_F2::RSTOUT1::SET
            + ACPI_F2::RSTOUT0::SET
            + ACPI_F2::EN_PME::SET,
    })?;
    sio.configure_hwm(crate::HWM_BASE)?;
    // Deep S3/S5 off; SUS_WARN_5VDUAL follows DSW (the reset value). ASUS
    // clears Deep S5 unless ErP is enabled.
    sio.configure_deep_sleep(DSLP_30::DEEP_S3_OPT::SET)
}
