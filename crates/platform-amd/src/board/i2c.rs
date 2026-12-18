// SPDX-License-Identifier: MIT OR Apache-2.0
//! The devices a board wires to the FCH's I2C buses: one description for
//! the OS, which finds them in ACPI ([`crate::acpi::i2c`]), and for the
//! payload, which drives the ones it has a driver for.
use fstart_driver_amd::fch::gpio::Trigger;

/// An I2C device, possibly one of several fitted alternatives.
#[derive(Debug, Clone, Copy)]
pub struct Device {
    /// ACPI hardware ID.
    pub hid: &'static str,
    /// ACPI compatible IDs.
    pub cids: &'static [&'static str],
    pub address: u8,
    pub interrupt: Option<GpioInterrupt>,
    /// HID descriptor register of a HID-over-I2C device.
    pub hid_descriptor_register: Option<u16>,
}

impl Device {
    /// The hardware ID, then the compatible IDs: they select the payload's
    /// driver.
    pub fn ids(&self) -> impl Iterator<Item = &'static str> {
        core::iter::once(self.hid).chain(self.cids.iter().copied())
    }
}

/// The interrupt of a device on a pad of the FCH GPIO controller, with the
/// trigger the pad is configured for.
#[derive(Debug, Clone, Copy)]
pub struct GpioInterrupt {
    pub pin: u8,
    pub trigger: Trigger,
}
