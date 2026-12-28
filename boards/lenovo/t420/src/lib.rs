//! Lenovo ThinkPad T420 board support package (Sandy Bridge with the
//! 6-series BD82X6X Cougar Point PCH, optional discrete GPU via hybrid
//! graphics, Ricoh RCE822 card reader, 8-MiB flash with GbE).
//!
//! The boot flow is the board's: one `main` per stage in `src/bin/`. This
//! library holds the board's facts and configuration and the mainboard work
//! those `main`s call. Each stage links what its `main` reaches.

#![no_std]

#[cfg(test)]
extern crate std;

pub mod acpi;
pub mod config;
pub mod mainboard;
/// The SMM handler, built into the separate SMM image.
#[cfg(feature = "smm")]
pub mod smm;

/// Lenovo ThinkPad T420 board marker: its facts are [`config`].
pub struct Board;

pub use config::*;
