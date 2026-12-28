//! Lenovo ThinkPad T530 / W530 / T430 board support package (Ivy Bridge with
//! the 7-series C216 Panther Point PCH, hybrid graphics, 12-MiB flash with
//! GbE).
//!
//! The boot flow is the board's: one `main` per stage in `src/bin/`. This
//! library holds the board's facts and configuration and the mainboard work
//! those `main`s call. Each stage links what its `main` reaches; only the
//! ACPI tables, which need the ramstage heap, sit behind a feature.

#![no_std]

#[cfg(all(feature = "w530", feature = "t430"))]
compile_error!("Enable at most one variant feature: w530 or t430");

#[cfg(test)]
extern crate std;

pub mod acpi;
pub mod config;
pub mod mainboard;
/// The SMM handler, built into the separate SMM image.
#[cfg(feature = "smm")]
pub mod smm;

/// Lenovo ThinkPad T530-family board marker: its facts are [`config`].
pub struct Board;

pub use config::*;
