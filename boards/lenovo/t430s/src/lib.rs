//! Lenovo ThinkPad T430s family board support package (Ivy Bridge with the
//! 7-series Panther Point C216 PCH, 16-MiB flash with GbE).
//!
//! Default build is ThinkPad T430s; feature `t431s` selects ThinkPad T431s
//! (eDP panel, Ricoh RCE822 card reader, soldered RAM channel 0, primary Fn
//! keys, no ThinkLight, no ExpressCard/Thunderbolt).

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
