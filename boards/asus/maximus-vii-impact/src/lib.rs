// SPDX-License-Identifier: MIT OR Apache-2.0
//! ASUS ROG Maximus VII Impact: Haswell desktop (LGA1150), Intel Z97 (Lynx
//! Point-H family), Nuvoton NCT6791D Super I/O, mini-ITX.
#![no_std]
#[cfg(test)]
extern crate std;

#[cfg(feature = "acpi")]
pub mod acpi;
mod config;
#[cfg(feature = "smm")]
pub mod smm;
pub mod superio;

pub use config::{HWM_BASE, PLATFORM, SUPERIO_PNP_BASE};
pub struct Board;
