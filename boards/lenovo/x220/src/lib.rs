//! Lenovo ThinkPad X220 / X220i / X1 board support package (Sandy Bridge
//! with the 6-series QM67 PCH and integrated graphics, 8-MiB flash with GbE).
//!
//! The boot flow is the board's: one `main` per stage in `src/bin/`. This
//! library holds the board's facts and configuration and the mainboard work
//! those `main`s call. Each stage links what its `main` reaches; only the
//! ACPI tables, which need the ramstage heap, sit behind a feature.

#![no_std]

#[cfg(test)]
extern crate std;

#[cfg(all(feature = "x220i", feature = "x1"))]
compile_error!("x220i and x1 are distinct board selections");

pub mod acpi;
pub mod config;
pub mod mainboard;
/// The SMM handler, built into the separate SMM image.
#[cfg(feature = "smm")]
pub mod smm;

/// Lenovo ThinkPad X220 / X220i / X1 board marker: its facts are [`config`].
pub struct Board;

pub use config::*;
