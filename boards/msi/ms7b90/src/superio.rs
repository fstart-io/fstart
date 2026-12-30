// SPDX-License-Identifier: MIT OR Apache-2.0
//! The NCT6797D Super I/O: COM1, the PS/2 port, the board's pins and power
//! settings, and its fans. Values and their order are those of the board's
//! own firmware (E7B90AMT.1HD) at its Setup defaults. That turns COM1 and
//! the parallel port off; here they stay on.
use fstart_core::services::{device::DeviceError, timer::Timer};
use fstart_driver_amd::fch::{
    FchHw,
    lpc::{self, WideIo},
};
use fstart_driver_superio::{
    ComPortConfig, KbcConfig, MouseConfig, ParallelConfig, SuperIoConfig,
    nct6797d::{
        ByteUpdate, FanChannel, FanCurve, HwmBank, HwmonConfig, MonitorUpdate, Nct6797d, PinDevice,
        PinUpdate,
    },
};

const HWM: u16 = 0x0a20;
/// The monitor's second window while the fans are set up, and for the OS.
const AUXILIARY_SETUP: u16 = 0x0a40;
const AUXILIARY: u16 = 0x0a30;
/// The vendor lets the ErP clock settle for 1.2 million dummy port reads,
/// about a microsecond each.
const ERP_SETTLE_US: u64 = 1_200_000;

const fn rmw(register: u8, preserve: u8, value: u8) -> ByteUpdate {
    ByteUpdate {
        register,
        preserve,
        value,
    }
}
const fn global(register: u8, preserve: u8, value: u8) -> PinUpdate {
    PinUpdate::Global(rmw(register, preserve, value))
}
const fn pin(device: PinDevice, register: u8, preserve: u8, value: u8) -> PinUpdate {
    PinUpdate::Device(device, rmw(register, preserve, value))
}

use PinDevice::*;

/// NCT6797DPeiInit, before the logical devices.
const BEFORE_DEVICES: &[PinUpdate] = &[
    global(0x27, 0xef, 0x10),
    global(0x2f, 0xfd, 0x00),
    global(0x2a, 0xfc, 0x00),
    pin(DeepSleep, 0xeb, 0xc3, 0x00),
    pin(DeepSleep, 0xed, 0xdf, 0x20),
    pin(DeepSleep, 0xea, 0xfc, 0x01),
];
/// NCT6797DPeiInit, with COM1 and the keyboard on.
const AFTER_DEVICES: &[PinUpdate] = &[
    global(0x27, 0xf7, 0x10),
    global(0x1a, 0xcf, 0x30),
    global(0x1b, 0xee, 0x00),
    global(0x2c, 0xfc, 0x01),
    pin(Gpio678, 0x30, 0xfd, 0x02),
    pin(Watchdog, 0x30, 0x7f, 0x80),
    pin(Gpio12345, 0x30, 0xf0, 0x0f),
    pin(Gpio12345, 0xe0, 0x6f, 0x00),
    pin(Gpio12345, 0xe1, 0x6f, 0x90),
    pin(Gpio12345, 0xe4, 0xfb, 0x04),
    global(0x1b, 0x3f, 0x80),
    global(0x27, 0xbf, 0x00),
    pin(Gpio12345, 0xf0, 0x3f, 0x40),
    pin(Gpio12345, 0xee, 0x7f, 0x80),
    pin(Gpio12345, 0xf4, 0xfe, 0x00),
    pin(Gpio12345, 0xeb, 0xfe, 0x01),
    pin(Gpio12345, 0xee, 0xcf, 0x30),
];
/// NCT6797DPeiInit, with the hardware monitor's window open.
const AFTER_MONITOR: &[PinUpdate] = &[
    pin(Hwmon, 0xe6, 0xfb, 0x00),
    pin(Hwmon, 0xea, 0xff, 0x8e),
    pin(Hwmon, 0xf7, 0x00, 0x87),
    pin(Hwmon, 0xf8, 0x00, 0x47),
    pin(Gpio0, 0xfa, 0xfd, 0x00),
    pin(GpioOpenDrain, 0xe3, 0x7f, 0x00),
    pin(GpioOpenDrain, 0xe4, 0xfe, 0x01),
    pin(GpioOpenDrain, 0xe1, 0xef, 0x00),
    pin(GpioOpenDrain, 0xe2, 0xf9, 0x00),
    pin(GpioOpenDrain, 0xe3, 0xbf, 0x00),
    pin(Acpi, 0xf0, 0xef, 0x10),
    pin(Acpi, 0xed, 0xff, 0x20),
    pin(Erp, 0x30, 0x80, 0x80),
    pin(Erp, 0xe4, 0x22, 0x22),
];
/// PowerLossPei: what the board does when AC power returns.
const POWER_OFF: &[PinUpdate] = &[pin(Acpi, 0xe4, 0x9f, 0x00), pin(Acpi, 0xe7, 0xef, 0x00)];
const POWER_ON: &[PinUpdate] = &[pin(Acpi, 0xe4, 0x9f, 0x20), pin(Acpi, 0xe7, 0xef, 0x10)];
/// AutoClearCmosPei.
const CMOS_CLEAR: &[PinUpdate] = &[global(0x2d, 0xf7, 0x00), pin(Hwmon, 0xeb, 0x3f, 0x00)];
/// ProjectConfig_PEI: the output of bit 7, high until here, goes low.
/// 7B90v1G leaves it high.
const PROJECT_PINS: &[PinUpdate] = &[pin(Gpio12345, 0xe1, 0x7f, 0x10)];
/// ProjectConfig_PEI, around its monitor settings.
const FAN_PINS: &[PinUpdate] = &[pin(Hwmon, 0xe8, 0x0d, 0x70), pin(Hwmon, 0xe8, 0xfe, 0x00)];
const SENSOR_PINS: &[PinUpdate] = &[global(0x24, 0xfb, 0x00), global(0x2a, 0xfb, 0x00)];
/// AutoClearCmos and SioProtocol DXE, and GenericSio's printer mode of the
/// parallel port. MsiOcDxe's pins are left out: they route the watchdog it
/// arms while it changes the base clock.
const LATE_PINS: &[PinUpdate] = &[
    pin(GpioOpenDrain, 0xf1, 0xf9, 0x00),
    global(0x2c, 0xfc, 0x01),
    // The datasheet's port mode field.
    pin(Parallel, 0xf0, 0xf8, 0x04),
];
/// SioDxeInit, with the monitor's window closed.
const MONITOR_SETUP: &[ByteUpdate] = &[
    rmw(0xe0, 0x00, 0x7f),
    rmw(0xe1, 0x00, 0x7f),
    rmw(0xe2, 0x00, 0x7f),
];

const SENSORS: &[MonitorUpdate<'static>] = &[
    MonitorUpdate {
        bank: HwmBank::Bank1,
        registers: &[rmw(0x52, 0xff, 0x01)],
    },
    MonitorUpdate {
        bank: HwmBank::Bank0,
        registers: &[rmw(0x5e, 0, 0x02), rmw(0x5d, 0, 0x02)],
    },
    MonitorUpdate {
        bank: HwmBank::Bank1,
        registers: &[rmw(0x53, 0, 0x5a), rmw(0x55, 0, 0x69)],
    },
    MonitorUpdate {
        bank: HwmBank::Bank6,
        registers: &[rmw(0x22, 0, 0x03)],
    },
    MonitorUpdate {
        bank: HwmBank::Bank0,
        registers: &[rmw(0x43, 0xdf, 0x00)],
    },
];
const SENSOR_START: &[MonitorUpdate<'static>] = &[MonitorUpdate {
    bank: HwmBank::Bank1,
    registers: &[rmw(0x52, 0xe6, 0x00)],
}];
const FAN_SETUP: &[MonitorUpdate<'static>] = &[
    MonitorUpdate {
        bank: HwmBank::Bank0,
        registers: &[rmw(0x04, 0xfe, 0x00)],
    },
    fan_extension(HwmBank::Bank2),
    fan_extension(HwmBank::Bank1),
    fan_extension(HwmBank::Bank3),
    fan_extension(HwmBank::Bank8),
    fan_extension(HwmBank::Bank9),
    MonitorUpdate {
        bank: HwmBank::Bank0,
        registers: &[rmw(0x5e, 0, 0x02), rmw(0x5d, 0, 0x02)],
    },
];
const FAN_EXTENSION: &[ByteUpdate] = &[rmw(0x68, 0, 0x00)];
const fn fan_extension(bank: HwmBank) -> MonitorUpdate<'static> {
    MonitorUpdate {
        bank,
        registers: FAN_EXTENSION,
    }
}

/// The CPU fan and the two system fans.
const FANS: [FanChannel; 3] = [FanChannel::Bank2, FanChannel::Bank3, FanChannel::Bank8];
/// Until the curves are set.
const MANUAL_DUTY: u8 = 0x7f;
const MODE: u8 = 2;

/// The curve of `channel` as the vendor leaves it for the OS: 20 % duty at
/// 0 degrees C, 30 % at 40, 50 % at 70 and 100 % at 90.
const fn curve(channel: FanChannel) -> FanCurve {
    FanCurve {
        channel,
        temperature_source: 0x08,
        temperature_points: Some([0, 40, 70, 90]),
        duty_points: [0x33, 0x4c, 0x7f, 0xff],
        critical_pwm_override: None,
        critical_temperature: 0x65,
        extension: [0x11, 0x00],
        step_up: 1,
        step_down: 1,
        mode_low_bits: MODE,
    }
}

const DEVICES: SuperIoConfig = SuperIoConfig {
    com1: Some(ComPortConfig {
        io_base: 0x3f8,
        irq: 4,
        baud_rate: 115_200,
    }),
    com2: None,
    keyboard: Some(KbcConfig {
        io_base: 0x60,
        io_ext: 0x64,
        irq: 1,
        enable_keyboard_irq: false,
    }),
    mouse: Some(MouseConfig { irq: 12 }),
    env_controller: None,
    parallel: Some(ParallelConfig {
        io_base: 0x378,
        irq: 5,
    }),
    cir: None,
    gpio: None,
    acpi_name: None,
    console_port: None,
};

fn chip() -> Result<Nct6797d, DeviceError> {
    Nct6797d::at_4e(DEVICES)
}

/// Before the console: the LPC decodes, the pins and COM1.
pub fn early(fch: &impl FchHw) -> Result<(), DeviceError> {
    lpc::enable_super_io(fch, false, true);
    lpc::enable_io_decode(fch, lpc::IoPortDecode::SERIAL0::SET);
    // POST codes reach the LPC bus, as with the vendor firmware.
    lpc::enable_port80(fch);
    lpc::set_wide_io(fch, WideIo::W2, 0x0a00, false);
    let mut chip = chip()?;
    chip.configure_pins(BEFORE_DEVICES)?;
    chip.init()?;
    chip.configure_pins(AFTER_DEVICES)
}

/// The temperature sensors are set up, for the curves that follow them.
pub struct Sensors(());

/// With the console: the power settings, the monitor, and the fans at a
/// fixed duty until [`fans`].
pub fn monitor(timer: &dyn Timer, power_on_after_fail: bool) -> Result<Sensors, DeviceError> {
    let chip = chip()?;
    let mut hwm = chip.enable_hwmon(HwmonConfig {
        base: HWM,
        auxiliary: None,
        setup: &[],
    })?;
    chip.configure_pins(AFTER_MONITOR)?;
    chip.calibrate_erp(timer, ERP_SETTLE_US)?;
    chip.configure_erp(false)?;
    chip.configure_pins(if power_on_after_fail {
        POWER_ON
    } else {
        POWER_OFF
    })?;
    chip.configure_pins(CMOS_CLEAR)?;
    for fan in FANS {
        hwm.set_manual_fan(fan, MODE, MANUAL_DUTY);
    }
    chip.configure_pins(PROJECT_PINS)?;
    chip.configure_pins(FAN_PINS)?;
    hwm.configure(SENSORS)?;
    chip.configure_pins(SENSOR_PINS)?;
    hwm.configure(SENSOR_START)?;
    Ok(Sensors(()))
}

/// The pins as the OS gets them.
pub fn late() -> Result<(), DeviceError> {
    chip()?.configure_pins(LATE_PINS)
}

/// The fan curves, then the monitor as the OS gets it.
pub fn fans(_: Sensors) -> Result<(), DeviceError> {
    let chip = chip()?;
    let mut hwm = chip.enable_hwmon(HwmonConfig {
        base: HWM,
        auxiliary: Some(AUXILIARY_SETUP),
        setup: &[],
    })?;
    hwm.configure_auxiliary(0x98)?;
    hwm.configure(FAN_SETUP)?;
    let mut hwm = chip.enable_hwmon(HwmonConfig {
        base: HWM,
        auxiliary: Some(AUXILIARY),
        setup: MONITOR_SETUP,
    })?;
    for fan in FANS {
        hwm.configure_fan(&curve(fan));
    }
    hwm.start();
    Ok(())
}

/// The ACPI devices of the serial, parallel and PS/2 ports, and their I/O.
pub fn acpi() -> fstart_platform_amd::acpi::Board {
    fstart_platform_amd::acpi::Board {
        i8042: true,
        lpc_aml: fstart_driver_superio::superio_dsdt_aml(&DEVICES),
        peripheral_io: alloc::vec![(0x3f8, 8), (0x378, 8), (0x60, 1), (0x64, 1)],
        ..Default::default()
    }
}
