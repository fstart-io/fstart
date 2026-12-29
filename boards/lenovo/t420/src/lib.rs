//! Lenovo ThinkPad T420 board support package (Sandy Bridge with the
//! 6-series BD82X6X Cougar Point PCH, optional discrete GPU via hybrid
//! graphics, Ricoh RCE822 card reader, 8-MiB flash with GbE).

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
