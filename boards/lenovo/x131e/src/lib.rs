//! Lenovo ThinkPad X131e board support package (Ivy Bridge with the
//! 7-series Panther Point PCH and integrated graphics, 12-MiB flash with GbE,
//! no PMH7).
//!
//! The boot flow is the board's: one `main` per stage in `src/bin/`. This
//! library holds the board's facts and configuration and the mainboard work
//! those `main`s call.

#![no_std]

#[cfg(test)]
extern crate std;

pub mod acpi;
pub mod config;
pub mod mainboard;
/// The SMM handler, built into the separate SMM image.
#[cfg(feature = "smm")]
pub mod smm;

/// Lenovo ThinkPad X131e board marker: its facts are [`config`].
pub struct Board;

pub use config::*;
