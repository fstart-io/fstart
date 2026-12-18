// SPDX-License-Identifier: MIT OR Apache-2.0
//! The FCH's I2C controllers for the DSDT, with the devices a board wires
//! to them ([`crate::board::i2c`]).

extern crate alloc;

use alloc::{format, vec::Vec};

use fstart_acpi::AmlError;
use fstart_acpi::descriptors::gpio::{GpioIntSharing, GpioIntTrigger};
use fstart_acpi::devices::i2c::{self, DesignWareSpeed};
use fstart_driver_amd::fch::{self, gpio::Trigger, i2c::Speed};

use crate::board::i2c::{Bus, Device, GpioInterrupt};

/// What a SoC's FCH gives one of its I2C controllers.
#[derive(Debug, Clone, Copy)]
pub struct Controller {
    /// The controller's number in the FCH, also its `_UID`.
    pub index: u8,
    /// Its MMIO base.
    pub base: u32,
    /// The IOAPIC input its interrupt is routed to.
    pub irq: u8,
}

/// `controller` (`AMDI0010`) for `\_SB`, named `I2C` and its number, with
/// the timing of `bus` and the devices on it.
pub fn controller_aml(controller: Controller, bus: &Bus) -> Result<Vec<u8>, AmlError> {
    let name = format!("I2C{:X}", controller.index);
    let path = format!("\\_SB.{name}");
    let timing = &bus.timing;
    let (speed, speed_hz) = match timing.speed {
        Speed::Standard => (DesignWareSpeed::Standard, 100_000),
        Speed::Fast => (DesignWareSpeed::Fast, 400_000),
    };
    let mut body = i2c::designware_timing_aml(
        speed,
        timing.scl_high,
        timing.scl_low,
        timing.sda_hold.unwrap_or(0),
    )?;
    for (position, device) in bus.devices.iter().enumerate() {
        body.extend(device_aml(device, position, &path, speed_hz)?);
    }
    fch::aml::i2c(
        &name,
        controller.index,
        controller.base,
        controller.irq,
        &body,
    )
}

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
fn device_aml(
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
