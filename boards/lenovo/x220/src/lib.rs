//! Lenovo ThinkPad X220 / X220i / X1 board support package (Sandy Bridge
//! with the 6-series QM67 PCH and integrated graphics, 8-MiB flash with GbE).

#![no_std]

#[cfg(test)]
extern crate std;

#[cfg(all(feature = "x220i", feature = "x1"))]
compile_error!("x220i and x1 are distinct board selections");

pub mod acpi;
pub mod config;
pub mod mainboard;
#[cfg(feature = "smm")]
pub mod smm;

pub struct Board;

pub use config::*;
