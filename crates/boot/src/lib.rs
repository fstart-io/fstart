//! Payload launch support: FIT/Linux, CrabEFI and crabios.

#![cfg_attr(not(feature = "std"), no_std)]

#[cfg(feature = "fit")]
pub mod fit;

#[cfg(feature = "crabefi-basic")]
extern crate alloc;
#[cfg(feature = "crabefi-basic")]
pub mod crabefi;
#[cfg(all(feature = "crabios", any(target_arch = "x86", target_arch = "x86_64")))]
pub mod crabios;
#[cfg(any(
    feature = "crabefi-basic",
    all(feature = "crabios", any(target_arch = "x86", target_arch = "x86_64"))
))]
mod live_ranges;
