//! Lenovo ThinkPad T520 / W520 board support package (Sandy Bridge with the
//! 6-series Cougar Point PCH, hybrid graphics, 8-MiB flash with GbE).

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
