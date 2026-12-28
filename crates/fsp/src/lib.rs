// SPDX-License-Identifier: MIT OR Apache-2.0
//! Intel Firmware Support Package (FSP 2.x, API mode).
//!
//! What the External Architecture Specification defines for every platform:
//! the image header ([`Component`]), the status codes ([`Error`]), the
//! hand-off blocks ([`hob`]) and the calls ([`api`]). The
//! configuration regions (UPDs) and the platform's own hand-off blocks belong
//! to the silicon driver.
//!
//! FSP-T runs before there is a stack; its call (`reset`) is part of the
//! reset entry.
#![no_std]

#[cfg(target_arch = "x86_64")]
pub mod api;
mod component;
pub mod hob;
pub mod memmap;
#[cfg(target_arch = "x86_64")]
pub mod ppi;
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
mod reset;
mod status;

pub use component::{Component, Identity, ImageError, Kind, components};
pub use status::{Error, Reset};
