// SPDX-License-Identifier: MIT OR Apache-2.0

extern crate alloc;

use alloc::{format, vec::Vec};

use fstart_acpi::AmlError;
use fstart_acpi::descriptors::gpio::{GpioIntSharing, GpioIntTrigger};
use fstart_acpi::devices::i2c::{self, DesignWareSpeed};
use fstart_driver_amd::fch::{self, gpio::Trigger, i2c::Speed};

use crate::board::i2c::{AcpiId, Bus, Device, GpioInterrupt, SpeedBus};

#[derive(Debug, Clone, Copy)]
pub struct Controller {
    pub name: &'static str,
    pub index: u8,
    pub base: u32,
    pub irq: u8,
}

pub fn controller_aml(controller: Controller, bus: &Bus) -> Result<Vec<u8>, AmlError> {
    let timing = &bus.timing;
    let settings = i2c::designware_timing_aml(
        designware_speed(timing.speed),
        timing.scl_high,
        timing.scl_low,
        timing.sda_hold.unwrap_or(0),
    )?;
    assemble(controller, timing.speed, &settings, bus.devices)
}

pub fn powered_controller_aml(
    controller: Controller,
    power: &[u8],
    bus: &SpeedBus,
) -> Result<Vec<u8>, AmlError> {
    assemble(controller, bus.speed, power, bus.devices)
}

fn designware_speed(speed: Speed) -> DesignWareSpeed {
    match speed {
        Speed::Standard => DesignWareSpeed::Standard,
        Speed::Fast => DesignWareSpeed::Fast,
    }
}

fn assemble(
    controller: Controller,
    speed: Speed,
    settings: &[u8],
    devices: &[Device],
) -> Result<Vec<u8>, AmlError> {
    let path = format!("\\_SB.{}", controller.name);
    let speed_hz = match speed {
        Speed::Standard => 100_000,
        Speed::Fast => 400_000,
    };
    let mut body = settings.to_vec();
    for (position, device) in devices.iter().enumerate() {
        body.extend(device_aml(device, position, &path, speed_hz)?);
    }
    fch::aml::i2c(
        controller.name,
        controller.index,
        controller.base,
        controller.irq,
        &body,
    )
}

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

fn device_aml(
    device: &Device,
    position: usize,
    bus: &str,
    speed_hz: u32,
) -> Result<Vec<u8>, AmlError> {
    let derived = format!("D{:02X}{position:X}", device.address);
    let (name, uid) = match device.acpi_id {
        Some(AcpiId { name, uid }) => (name, uid),
        None => (derived.as_str(), position as u32),
    };
    i2c::I2cDevice {
        name,
        hid: device.hid,
        cids: device.cids,
        uid,
        bus,
        address: device.address.into(),
        speed_hz,
        interrupt: device.interrupt.map(gpio_interrupt),
        hid_descriptor: device.hid_descriptor_register,
    }
    .dsdt_aml()
}
