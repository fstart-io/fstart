//! Lenovo ThinkPad X201 board support package (Arrandale with the
//! Ironlake uncore, QM57 PCH, 8-MiB flash).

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
