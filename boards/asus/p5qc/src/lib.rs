//! ASUS P5QC family: LGA775 desktops with a P43 or P45 and an ICH10.
#![no_std]

pub mod acpi;
pub mod config;
pub mod mainboard;
#[cfg(feature = "smm")]
pub mod smm;

pub struct Board;
pub use config::*;
