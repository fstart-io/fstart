//! Lenovo ThinkPad L520 board support package (Sandy Bridge with the
//! 6-series Cougar Point PCH and integrated/PEG graphics, 4-MiB flash).

#![no_std]

#[cfg(test)]
extern crate std;

pub mod acpi;
pub mod config;
pub mod mainboard;
#[cfg(feature = "smm")]
pub mod smm;

pub struct Board;

pub use config::*;
