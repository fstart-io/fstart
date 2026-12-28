//! Lenovo ThinkPad X230 family board support package (Ivy Bridge with the
//! 7-series Panther Point C216 PCH and integrated graphics): `x230` (default),
//! `x230t`, `x230_edp` (12 MiB flash with GbE) and `x230s` (16 MiB flash with
//! GbE, no TPM 1.2).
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

/// Lenovo ThinkPad X230 board marker: its facts are [`config`].
pub struct Board;

pub use config::*;
