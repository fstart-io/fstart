//! Lenovo ThinkPad T530 / W530 / T430 board support package (Ivy Bridge with
//! the 7-series C216 Panther Point PCH, hybrid graphics, 12-MiB flash with
//! GbE).

#![no_std]

#[cfg(all(feature = "w530", feature = "t430"))]
compile_error!("Enable at most one variant feature: w530 or t430");

#[cfg(test)]
extern crate std;

pub mod acpi;
pub mod config;
pub mod mainboard;
#[cfg(feature = "smm")]
pub mod smm;

pub struct Board;

pub use config::*;
