// SPDX-License-Identifier: MIT OR Apache-2.0
//! Devices wired to an FCH I2C bus, shared by ACPI and payload discovery.
use fstart_acpi::devices::i2c;
use fstart_driver_amd::fch;

/// An I2C device, possibly one of several fitted alternatives.
#[derive(Debug, Clone, Copy)]
pub struct Device {
    pub name: &'static str,
    pub uid: u32,
    /// ACPI hardware and compatible IDs, which select the payload's driver.
    pub ids: &'static [&'static str],
    pub address: u8,
    pub interrupt: Option<GpioInterrupt>,
    /// HID descriptor register of a HID-over-I2C device.
    pub hid_descriptor_register: Option<u16>,
}

/// A GPIO interrupt as its pad is configured.
#[derive(Debug, Clone, Copy)]
pub enum GpioInterrupt {
    /// Level-triggered, read from the pad.
    Level { pin: u8, active_low: bool },
    /// Edge-triggered, latched in the pad's interrupt status.
    Edge { pin: u8, falling: bool },
}

impl Device {
    pub(crate) fn acpi<'a>(&self, bus: &'a str, speed_hz: u32) -> i2c::I2cDevice<'a> {
        let interrupt = self.interrupt.map(|interrupt| match interrupt {
            GpioInterrupt::Level { pin, active_low } => i2c::GpioInterrupt {
                controller: fch::aml::GPIO_PATH,
                pin: pin.into(),
                edge: false,
                active_low,
            },
            GpioInterrupt::Edge { pin, falling } => i2c::GpioInterrupt {
                controller: fch::aml::GPIO_PATH,
                pin: pin.into(),
                edge: true,
                active_low: falling,
            },
        });
        i2c::I2cDevice {
            name: self.name,
            uid: self.uid,
            ids: self.ids,
            bus,
            address: self.address.into(),
            speed_hz,
            interrupt,
            hid_descriptor: self.hid_descriptor_register,
        }
    }
}
