//! Lenovo ThinkPad T430s family board support package (Ivy Bridge with the
//! 7-series Panther Point C216 PCH, 16-MiB flash with GbE).
//!
//! Default build is ThinkPad T430s; feature `t431s` selects ThinkPad T431s
//! (eDP panel, Ricoh RCE822 card reader, soldered RAM channel 0, primary Fn
//! keys, no ThinkLight, no ExpressCard/Thunderbolt).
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

/// Lenovo ThinkPad T430s / T431s board marker: its facts are [`config`].
pub struct Board;

pub use config::*;
