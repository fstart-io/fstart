// SPDX-License-Identifier: MIT OR Apache-2.0
//! Family 17h Raven/Picasso/Pollock register geometry, not Intel-compatible IP.
use crate::board::i2c;
use crate::soc::Soc;
use fstart_driver_amd::{
    dxio::Descriptor,
    fch::{
        emmc, espi,
        gpio::{Bank, Pad},
        sandstone::{legacy, preinit::SpiConfig, usb},
    },
    nbio::rv as nbio,
};

pub use super::init::{Chipset, FchUp, Runtime, State, Trained};

pub enum Picasso {}
impl Soc for Picasso {
    const MAX_DIES: usize = 1;
    const SMU: fstart_driver_amd::smu::Mailbox = fstart_driver_amd::smu::v10::MAILBOX;
    /// GPIO bank 0: pins 0-144, no pad 63.
    const GPIO_BANK: &'static Bank = fstart_driver_amd::fch::sandstone::GPIO_BANK;
    const I2C: &'static [usize] = fstart_driver_amd::fch::sandstone::I2C;
    fn ioms_fabric_id(_: u8) -> u8 {
        9
    }
}
impl fstart_driver_amd::dxio::DxioSoc for Picasso {
    const DXIO_SERVICE: u32 = fstart_driver_amd::smu::v10::DXIO_SERVICE;
}
/// Microcode for PCO B0/B1 and RV2 A0, the three vendor .bin inputs.
impl fstart_driver_amd::ccx::microcode::Family for Picasso {
    const SIGNATURES: &'static [u32] = &[0x00810f10, 0x00810f80, 0x00820f00];
    const MAX_PATCHES: usize = 3;
}
pub type Die<P> = fstart_driver_amd::df::Die<Picasso, P>;
pub const ECAM: u64 = 0xf800_0000;
pub const ECAM_BUSES: u8 = 64;
pub const UART_BASES: [usize; 4] = [0xfedc9000, 0xfedca000, 0xfedce000, 0xfedcf000];
pub const UART_AOAC: [u8; 4] = [11, 12, 16, 26];
pub const EARLY_AOAC: &[u8] = &[17, 7, 8, 9, 27];

#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub fch: FchConfig,
    pub pcie: &'static [Descriptor],
    pub usb: usb::Config,
    pub emmc: Option<emmc::Config>,
    pub graphics: nbio::gfx::Config,
    pub i2c: I2cBuses,
}

impl Config {
    pub fn routes(&self) -> Result<legacy::Routes, legacy::TooManyControllers> {
        legacy::Routes::new(
            [self.fch.console_uart],
            i2c::buses(&self.i2c).map(|(controller, _)| controller),
        )
    }
}

pub type I2cBuses = [Option<i2c::Bus>; fstart_driver_amd::fch::sandstone::I2C.len()];

#[derive(Debug, Clone, Copy)]
pub struct FchConfig {
    pub console_uart: u8,
    pub spi: SpiConfig,
    pub espi: Option<(espi::Config, &'static [Pad])>,
}
