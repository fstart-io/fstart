// SPDX-License-Identifier: MIT OR Apache-2.0
use fstart_driver_amd::fch::{
    gpio::Trigger,
    i2c::{Speed, Timing},
};

#[derive(Debug, Clone, Copy)]
pub struct Bus {
    pub timing: Timing,
    pub devices: &'static [Device],
}

#[derive(Debug, Clone, Copy)]
pub struct SpeedBus {
    pub speed: Speed,
    pub devices: &'static [Device],
}

pub(crate) fn buses<B>(controllers: &[Option<B>]) -> impl Iterator<Item = (u8, &B)> {
    (0..=u8::MAX)
        .zip(controllers)
        .filter_map(|(controller, bus)| Some((controller, bus.as_ref()?)))
}

#[derive(Debug, Clone, Copy)]
pub struct Device {
    pub hid: &'static str,
    pub cids: &'static [&'static str],
    pub address: u8,
    pub interrupt: Option<GpioInterrupt>,
    pub hid_descriptor_register: Option<u16>,
    pub acpi_id: Option<AcpiId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcpiId {
    pub name: &'static str,
    pub uid: u32,
}

impl Device {
    pub fn ids(&self) -> impl Iterator<Item = &'static str> {
        core::iter::once(self.hid).chain(self.cids.iter().copied())
    }
}

#[derive(Debug, Clone, Copy)]
pub struct GpioInterrupt {
    pub pin: u8,
    pub trigger: Trigger,
}
