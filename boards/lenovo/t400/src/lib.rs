//! Lenovo ThinkPad T400 / T500 / R400 / W500 / R500 board support package
//! (GM45/ICH9M, Socket P, optional hybrid/discrete graphics, Mini Dock serial).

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
