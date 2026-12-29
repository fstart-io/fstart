//! Lenovo ThinkPad X131e board support package (Ivy Bridge with the
//! 7-series Panther Point PCH and integrated graphics, 12-MiB flash with GbE,
//! no PMH7).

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
