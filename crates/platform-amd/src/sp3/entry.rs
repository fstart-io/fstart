//! Reset entry of the PSP-copied reset image (BIOS directory entry 0x62, `0x75ff_fff0`).

// The stage bundle links the stage runtime (allocator, anchor, the
// arch entry `_start_ram` jumps into) even before the flow calls into it.
#[cfg(feature = "bundle")]
use fstart_stage as _;

pub use fstart_arch::x86::psp_reset::{ApRoute, RouteError};
#[cfg(all(target_os = "none", feature = "bundle"))]
pub use fstart_arch::x86::psp_reset::{bsp_bist, set_ap_route};
