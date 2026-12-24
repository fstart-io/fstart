// SPDX-License-Identifier: MIT OR Apache-2.0
//! Pads of the C621 PCH, from coreboot's `tp_pch_gpio.h` in its order. Pads it
//! calls reserved keep their reset state.

use fstart_driver_intel::sunrise_point::{
    gpio::{Group, Pad, PadConfig},
    gpio_config::{self as cfg, NativeFunction, Owner, Pull, Reset, Route, Trigger},
};

const fn pad(group: Group, pin: u8) -> Pad {
    match group.pad(pin) {
        Ok(pad) => pad,
        Err(_) => panic!("no such pad"),
    }
}
const fn native(pad: Pad, reset: Reset, function: NativeFunction) -> PadConfig {
    cfg::native(pad, Pull::None, reset, function)
}
const fn input(pad: Pad, reset: Reset, trigger: Trigger, owner: Owner) -> PadConfig {
    cfg::input(pad, Pull::None, reset, trigger, owner)
}

pub const PADS: &[PadConfig] = &[
    input(
        pad(Group::A, 0),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    // LAD0
    native(pad(Group::A, 1), Reset::Deep, NativeFunction::Nf1),
    // LAD1
    native(pad(Group::A, 2), Reset::Deep, NativeFunction::Nf1),
    // LAD2
    native(pad(Group::A, 3), Reset::Deep, NativeFunction::Nf1),
    // LAD3
    native(pad(Group::A, 4), Reset::Deep, NativeFunction::Nf1),
    // LFRAME#
    native(pad(Group::A, 5), Reset::Deep, NativeFunction::Nf1),
    // SERIRQ
    native(pad(Group::A, 6), Reset::Deep, NativeFunction::Nf1),
    // PIRQA#
    native(pad(Group::A, 7), Reset::Deep, NativeFunction::Nf1),
    // CLKRUN#
    native(pad(Group::A, 8), Reset::Deep, NativeFunction::Nf1),
    // CLKOUT_LPC0
    native(pad(Group::A, 9), Reset::Deep, NativeFunction::Nf1),
    input(
        pad(Group::A, 10),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::A, 11),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::A, 12),
        Reset::Platform,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::A, 13),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::A, 14),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::A, 15),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::A, 16),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::A, 17),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::A, 18),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::A, 20),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    cfg::output(pad(Group::A, 21), true, Reset::Deep),
    input(
        pad(Group::A, 22),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::A, 23),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    // CORE_VID0
    native(pad(Group::B, 0), Reset::Deep, NativeFunction::Nf1),
    // CORE_VID1
    native(pad(Group::B, 1), Reset::Deep, NativeFunction::Nf1),
    input(
        pad(Group::B, 2),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::B, 3),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::B, 4),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::B, 5),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::B, 6),
        Reset::Platform,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::B, 7),
        Reset::Platform,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::B, 8),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::B, 9),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::B, 10),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    cfg::output(pad(Group::B, 11), true, Reset::Deep),
    // GLB_RST_WARN_N#
    native(pad(Group::B, 12), Reset::Deep, NativeFunction::Nf1),
    // PLTRST#
    native(pad(Group::B, 13), Reset::Deep, NativeFunction::Nf1),
    // SPKR
    native(pad(Group::B, 14), Reset::Deep, NativeFunction::Nf1),
    input(
        pad(Group::B, 15),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::B, 16),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::B, 17),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::B, 18),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    cfg::output(pad(Group::B, 19), true, Reset::Deep),
    cfg::output(pad(Group::B, 20), true, Reset::Deep),
    input(
        pad(Group::B, 21),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    cfg::output(pad(Group::B, 22), false, Reset::Deep),
    // PCHHOT#
    native(pad(Group::B, 23), Reset::Resume, NativeFunction::Nf2),
    input(
        pad(Group::F, 0),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::F, 1),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::F, 2),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::F, 3),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    // Low once the BMC is ready.
    input(
        pad(Group::F, 4),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::F, 5),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    cfg::output(pad(Group::F, 6), false, Reset::Platform),
    cfg::output(pad(Group::F, 7), false, Reset::Platform),
    cfg::output(pad(Group::F, 8), false, Reset::Platform),
    input(
        pad(Group::F, 9),
        Reset::Platform,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    // SATA_SCLOCK
    native(pad(Group::F, 10), Reset::Deep, NativeFunction::Nf1),
    // SATA_SLOAD
    native(pad(Group::F, 11), Reset::Deep, NativeFunction::Nf1),
    input(
        pad(Group::F, 12),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    // SATA_SDATAOUT2
    native(pad(Group::F, 13), Reset::Deep, NativeFunction::Nf1),
    // SSATA_LED#
    native(pad(Group::F, 14), Reset::Deep, NativeFunction::Nf3),
    input(
        pad(Group::F, 15),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::F, 16),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::F, 17),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::F, 18),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    // LAN_SMBCLK
    native(pad(Group::F, 19), Reset::Deep, NativeFunction::Nf1),
    // LAN_SMBDATA
    native(pad(Group::F, 20), Reset::Deep, NativeFunction::Nf1),
    // LAN_SMBALRT#
    native(pad(Group::F, 21), Reset::Deep, NativeFunction::Nf1),
    // SSATA_SCLOCK
    native(pad(Group::F, 22), Reset::Deep, NativeFunction::Nf3),
    // SSATA_SLOAD
    native(pad(Group::F, 23), Reset::Deep, NativeFunction::Nf3),
    // SMBALERT#
    native(pad(Group::C, 2), Reset::Deep, NativeFunction::Nf1),
    cfg::output(pad(Group::C, 5), false, Reset::Deep),
    input(
        pad(Group::C, 8),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    cfg::output(pad(Group::C, 9), true, Reset::Deep),
    // The source labels this one GPP_C10 but configures C8 again.
    input(
        pad(Group::C, 8),
        Reset::Platform,
        Trigger::Both,
        Owner::Acpi,
    ),
    input(
        pad(Group::C, 11),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::C, 12),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::C, 13),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    cfg::interrupt(
        pad(Group::C, 14),
        Pull::None,
        Reset::Platform,
        Trigger::Level,
        false,
        Route::Sci,
    ),
    input(
        pad(Group::C, 15),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::C, 16),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::C, 17),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::C, 18),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::C, 19),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::C, 21),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::C, 22),
        Reset::Platform,
        Trigger::Level,
        Owner::Acpi,
    ),
    input(pad(Group::C, 23), Reset::Deep, Trigger::Level, Owner::Acpi),
    input(
        pad(Group::D, 0),
        Reset::Platform,
        Trigger::Level,
        Owner::Acpi,
    ),
    cfg::output(pad(Group::D, 1), false, Reset::Deep),
    input(
        pad(Group::D, 2),
        Reset::Platform,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::D, 3),
        Reset::Platform,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    cfg::output(pad(Group::D, 4), true, Reset::Deep),
    input(
        pad(Group::D, 5),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::D, 6),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::D, 7),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::D, 8),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::D, 9),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::D, 10),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::D, 11),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::D, 12),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::D, 13),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::D, 14),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    // SSATA_SDATAOUT0
    native(pad(Group::D, 15), Reset::Deep, NativeFunction::Nf3),
    input(
        pad(Group::D, 16),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::D, 17),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::D, 18),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    cfg::output(pad(Group::D, 19), true, Reset::Deep),
    input(
        pad(Group::D, 20),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::D, 21),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::D, 22),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::D, 23),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(pad(Group::E, 0), Reset::Deep, Trigger::Level, Owner::Acpi),
    input(pad(Group::E, 1), Reset::Deep, Trigger::Level, Owner::Acpi),
    input(
        pad(Group::E, 2),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    // CPU_GP0
    native(pad(Group::E, 3), Reset::Deep, NativeFunction::Nf1),
    input(
        pad(Group::E, 4),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::E, 5),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::E, 6),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::E, 7),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    // SATA_LED#
    native(pad(Group::E, 8), Reset::Deep, NativeFunction::Nf1),
    // USB_OC0#
    native(pad(Group::E, 9), Reset::Deep, NativeFunction::Nf1),
    input(
        pad(Group::E, 10),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::E, 11),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::E, 12),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(pad(Group::Gpd, 1), Reset::Resume, Trigger::Off, Owner::Acpi),
    input(pad(Group::Gpd, 2), Reset::Resume, Trigger::Off, Owner::Acpi),
    // PWRBTN#
    native(pad(Group::Gpd, 3), Reset::Resume, NativeFunction::Nf1),
    // SLP_S3#
    native(pad(Group::Gpd, 4), Reset::Resume, NativeFunction::Nf1),
    // SLP_S4#
    native(pad(Group::Gpd, 5), Reset::Resume, NativeFunction::Nf1),
    input(pad(Group::Gpd, 6), Reset::Resume, Trigger::Off, Owner::Acpi),
    input(pad(Group::Gpd, 7), Reset::Resume, Trigger::Off, Owner::Acpi),
    input(pad(Group::Gpd, 8), Reset::Resume, Trigger::Off, Owner::Acpi),
    input(pad(Group::Gpd, 9), Reset::Resume, Trigger::Off, Owner::Acpi),
    input(
        pad(Group::Gpd, 10),
        Reset::Resume,
        Trigger::Off,
        Owner::Acpi,
    ),
    // GBEPHY
    native(pad(Group::Gpd, 11), Reset::Resume, NativeFunction::Nf1),
    // LAN_TDO
    native(pad(Group::I, 0), Reset::Deep, NativeFunction::Nf2),
    // LAN_TCK
    native(pad(Group::I, 1), Reset::Deep, NativeFunction::Nf2),
    // LAN_TMS
    native(pad(Group::I, 2), Reset::Deep, NativeFunction::Nf2),
    // LAN_TDI
    native(pad(Group::I, 3), Reset::Deep, NativeFunction::Nf2),
    input(
        pad(Group::I, 4),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::I, 5),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::I, 6),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    // LAN_TRST_IN
    native(pad(Group::I, 7), Reset::Deep, NativeFunction::Nf2),
    input(
        pad(Group::I, 8),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::I, 9),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::I, 10),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    // LAN_LED_P0_0
    native(pad(Group::J, 0), Reset::Deep, NativeFunction::Nf1),
    // LAN_LED_P0_1
    native(pad(Group::J, 1), Reset::Deep, NativeFunction::Nf1),
    // LAN_LED_P1_0
    native(pad(Group::J, 2), Reset::Deep, NativeFunction::Nf1),
    // LAN_LED_P1_1
    native(pad(Group::J, 3), Reset::Deep, NativeFunction::Nf1),
    // LAN_LED_P2_0
    native(pad(Group::J, 4), Reset::Deep, NativeFunction::Nf1),
    // LAN_LED_P2_1
    native(pad(Group::J, 5), Reset::Deep, NativeFunction::Nf1),
    // LAN_LED_P3_0
    native(pad(Group::J, 6), Reset::Deep, NativeFunction::Nf1),
    // LAN_LED_P3_1
    native(pad(Group::J, 7), Reset::Deep, NativeFunction::Nf1),
    // LAN_I2C_SCL_MDC_P0
    native(pad(Group::J, 8), Reset::Deep, NativeFunction::Nf1),
    // LAN_I2C_SDA_MDIO_P0
    native(pad(Group::J, 9), Reset::Deep, NativeFunction::Nf1),
    // LAN_I2C_SCL_MDC_P1
    native(pad(Group::J, 10), Reset::Deep, NativeFunction::Nf1),
    // LAN_I2C_SDA_MDIO_P1
    native(pad(Group::J, 11), Reset::Deep, NativeFunction::Nf1),
    // LAN_I2C_SCL_MDC_P2
    native(pad(Group::J, 12), Reset::Deep, NativeFunction::Nf1),
    // LAN_I2C_SDA_MDIO_P2
    native(pad(Group::J, 13), Reset::Deep, NativeFunction::Nf1),
    // LAN_I2C_SCL_MDC_P3
    native(pad(Group::J, 14), Reset::Deep, NativeFunction::Nf1),
    // LAN_I2C_SDA_MDIO_P3
    native(pad(Group::J, 15), Reset::Deep, NativeFunction::Nf1),
    // LAN_SDP_P0_0
    native(pad(Group::J, 16), Reset::Deep, NativeFunction::Nf1),
    input(
        pad(Group::J, 17),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    // LAN_SDP_P1_0
    native(pad(Group::J, 18), Reset::Deep, NativeFunction::Nf1),
    input(
        pad(Group::J, 19),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    // LAN_SDP_P2_0
    native(pad(Group::J, 20), Reset::Deep, NativeFunction::Nf1),
    input(
        pad(Group::J, 21),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    // LAN_SDP_P3_0
    native(pad(Group::J, 22), Reset::Deep, NativeFunction::Nf1),
    input(
        pad(Group::J, 23),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::K, 0),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::K, 1),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::K, 2),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::K, 3),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::K, 4),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::K, 5),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::K, 6),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    native(pad(Group::K, 7), Reset::Deep, NativeFunction::Nf1),
    // LAN_NCSI_ARB_IN
    native(pad(Group::K, 8), Reset::Deep, NativeFunction::Nf1),
    // LAN_NCSI_ARB_OUT
    native(pad(Group::K, 9), Reset::Deep, NativeFunction::Nf1),
    // PE_RST#
    native(pad(Group::K, 10), Reset::Deep, NativeFunction::Nf1),
    input(
        pad(Group::G, 0),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::G, 1),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::G, 2),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::G, 3),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::G, 4),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::G, 5),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::G, 6),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::G, 7),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::G, 8),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::G, 9),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::G, 10),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::G, 11),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::G, 12),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::G, 13),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::G, 14),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::G, 15),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::G, 16),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    // ADR_COMPLETE
    native(pad(Group::G, 17), Reset::Deep, NativeFunction::Nf1),
    // NMI#
    native(pad(Group::G, 18), Reset::Deep, NativeFunction::Nf1),
    // SMI#
    native(pad(Group::G, 19), Reset::Deep, NativeFunction::Nf1),
    input(
        pad(Group::G, 21),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    cfg::output(pad(Group::G, 22), true, Reset::Deep),
    input(
        pad(Group::G, 23),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::H, 0),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::H, 1),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::H, 2),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::H, 3),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::H, 4),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::H, 6),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::H, 7),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::H, 8),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::H, 9),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::H, 12),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::H, 15),
        Reset::Platform,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::H, 18),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::H, 19),
        Reset::Platform,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::H, 20),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::H, 21),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::H, 22),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::H, 23),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    // CSME_INTR_OUT
    native(pad(Group::L, 1), Reset::Deep, NativeFunction::Nf1),
    input(
        pad(Group::L, 2),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::L, 3),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::L, 4),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::L, 5),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::L, 6),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::L, 7),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::L, 8),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::L, 9),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::L, 10),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::L, 11),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::L, 12),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::L, 13),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::L, 14),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::L, 15),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::L, 16),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::L, 17),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::L, 18),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
    input(
        pad(Group::L, 19),
        Reset::Deep,
        Trigger::Off,
        Owner::GpioDriver,
    ),
];
