// SPDX-License-Identifier: MIT OR Apache-2.0
//! The FCH I2C buses a board uses and the devices it wires to them: one
//! description for the OS, which finds them in ACPI
//! ([`crate::acpi::i2c`]), and for the payload, which drives the devices
//! it has a driver for.
use fstart_driver_amd::fch::{
    gpio::Trigger,
    i2c::{Speed, Timing},
};

/// The bus of an FCH I2C controller: the controller's timing and the
/// devices on it. A SoC's configuration has one for each controller a
/// board uses, in an array with an entry per controller of its FCH.
#[derive(Debug, Clone, Copy)]
pub struct Bus {
    pub timing: Timing,
    pub devices: &'static [Device],
}

/// The bus of an FCH I2C controller that keeps the timing it has: the
/// speed it runs at, which is all the OS is told, and the devices on it.
#[derive(Debug, Clone, Copy)]
pub struct SpeedBus {
    pub speed: Speed,
    pub devices: &'static [Device],
}

/// The buses of `controllers`, which has an entry per controller of the
/// FCH, each with its controller's number.
pub(crate) fn buses<B>(controllers: &[Option<B>]) -> impl Iterator<Item = (u8, &B)> {
    (0..=u8::MAX)
        .zip(controllers)
        .filter_map(|(controller, bus)| Some((controller, bus.as_ref()?)))
}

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
    /// The ACPI name and `_UID` of a device an OS knows by them, as the
    /// vendor's tables have them. `None` derives both from the address and
    /// the position on the bus.
    pub acpi_id: Option<AcpiId>,
}

/// The ACPI name and `_UID` a board states for a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcpiId {
    pub name: &'static str,
    pub uid: u32,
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
