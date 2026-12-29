//! QEMU SiFive U board support package.

#![no_std]

pub mod config;

pub struct Board;

pub use config::*;
