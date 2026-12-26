//! Ampere platform flows: the non-secure firmware (BL33) Ampere's TF-A starts.

#![no_std]

#[cfg(feature = "acpi")]
extern crate alloc;

pub mod ac01;

#[cfg(feature = "host")]
mod host;
#[cfg(feature = "host")]
pub use host::Plan;

#[cfg(all(feature = "bundle-bl33", target_arch = "aarch64"))]
#[doc(hidden)]
pub use fstart_stage as stage_runtime;

/// Declare a board's stage `main`.
#[macro_export]
macro_rules! entry {
    ($main:path) => { $crate::stage_runtime::stage_bin!(main: $main); };
}
