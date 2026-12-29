//! Lenovo ThinkPad X230 family board support package (Ivy Bridge with the
//! 7-series Panther Point C216 PCH and integrated graphics): `x230` (default),
//! `x230t`, `x230_edp` (12 MiB flash with GbE) and `x230s` (16 MiB flash with
//! GbE, no TPM 1.2).

#![no_std]

#[cfg(test)]
extern crate std;

pub mod acpi;
pub mod config;
pub mod mainboard;
#[cfg(feature = "smm")]
pub mod smm;

pub struct Board;

pub use config::*;
