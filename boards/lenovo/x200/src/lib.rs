//! Lenovo ThinkPad X200 board support package (8-MiB 6D flash layout,
//! integrated GM45 graphics).

#![no_std]

#[cfg(test)]
extern crate std;

pub mod acpi;
pub mod config;
pub mod ec;
pub mod mainboard;
#[cfg(feature = "smm")]
pub mod smm;

pub struct Board;

pub use config::*;
