// SPDX-License-Identifier: MIT OR Apache-2.0
//! The devices on the FCH's I2C buses ([`crate::board::i2c`]) for the
//! DSDT.

extern crate alloc;

use alloc::{format, vec::Vec};

use fstart_acpi::AmlError;
use fstart_acpi::descriptors::gpio::{GpioIntSharing, GpioIntTrigger};
use fstart_acpi::devices::i2c;
use fstart_driver_amd::fch::{self, gpio::Trigger};

use crate::board::i2c::{Device, GpioInterrupt};

/// `interrupt` on the FCH GPIO controller, as the ACPI crate takes it.
fn gpio_interrupt(interrupt: GpioInterrupt) -> i2c::GpioInterrupt<'static> {
    i2c::GpioInterrupt {
        controller: fch::aml::GPIO_PATH,
        pin: interrupt.pin.into(),
        trigger: match interrupt.trigger {
            Trigger::LevelHigh => GpioIntTrigger::LevelHigh,
            Trigger::LevelLow => GpioIntTrigger::LevelLow,
            Trigger::EdgeHigh => GpioIntTrigger::EdgeRising,
            Trigger::EdgeLow => GpioIntTrigger::EdgeFalling,
            Trigger::BothEdges => GpioIntTrigger::EdgeBoth,
        },
        sharing: GpioIntSharing::Exclusive,
    }
}

/// `device`, the one at `position` on its bus, below the controller at the
/// ACPI path `bus`, which runs at `speed_hz`. Its name is its address and
/// its position, which is also its `_UID`.
pub(crate) fn device_aml(
    device: &Device,
    position: usize,
    bus: &str,
    speed_hz: u32,
) -> Result<Vec<u8>, AmlError> {
    let ids: Vec<_> = device.ids().collect();
    i2c::I2cDevice {
        name: &format!("D{:02X}{position:X}", device.address),
        ids: &ids,
        uid: position as u32,
        bus,
        address: device.address.into(),
        speed_hz,
        interrupt: device.interrupt.map(gpio_interrupt),
        hid_descriptor: device.hid_descriptor_register,
    }
    .dsdt_aml()
}
