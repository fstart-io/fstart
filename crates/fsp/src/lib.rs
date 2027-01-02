// SPDX-License-Identifier: MIT OR Apache-2.0
//! Intel Firmware Support Package (FSP 2.x, API mode).
#![no_std]

#[cfg(target_arch = "x86_64")]
pub mod api;
mod component;
pub mod hob;
pub mod memmap;
#[cfg(target_arch = "x86_64")]
pub mod ppi;
pub mod rebase;
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
mod reset;
mod status;

pub use component::{Component, Identity, ImageError, Kind, components};
pub use rebase::{RebaseError, rebase_in_place};
pub use status::{Error, Reset, Status};
