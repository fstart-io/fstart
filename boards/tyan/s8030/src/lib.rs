//! Tyan S8030 (S8030GM2NE, S8030GM4NE-2T): AMD SP3 Rome/Milan; the same
//! image goes into both 16 MiB halves of the 32 MiB flash.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod bmc;
pub mod dxio;
pub mod gpio;
pub mod platform;
pub mod policy;
#[cfg(feature = "smm")]
mod smm;

pub struct Board;
