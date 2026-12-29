#![no_std]

#[cfg(any(feature = "payload-linux", feature = "payload-uefi"))]
extern crate alloc;
#[cfg(feature = "stage")]
extern crate ufmt;

#[cfg(feature = "stage")]
mod boot;

// The BROM contract and its MMIO addresses belong to this platform, not arch.
#[cfg(all(feature = "stage", feature = "aarch64", target_arch = "aarch64"))]
core::arch::global_asm!(include_str!("entry_aarch64.S"));
#[cfg(all(feature = "stage", feature = "riscv64", target_arch = "riscv64"))]
core::arch::global_asm!(include_str!("entry_riscv64.S"));

/// Lines the stages log that the boot tests (`host::boot_tests`) check.
pub mod messages {
    pub const MIB_DRAM: &str = "MiB DRAM";
    pub const INVALID_MEMORY_POLICY: &str = "invalid mainstage memory policy";
    pub const LINUX_FIRST_STEP: &str = "FFS mount";
}

pub mod compression {
    use fstart_core::Compression;
    /// Stored so the SRAM bootblock links no decoder.
    pub const MAIN_STAGE: Compression = Compression::None;
    /// Stored: LZ4 through block-backed boot media reads byte by byte and is
    /// far slower than the larger flat read.
    pub const PAYLOAD: Compression = Compression::None;
}

#[cfg(all(feature = "stage", target_arch = "arm"))]
pub mod fel;
#[cfg(all(feature = "stage", target_arch = "aarch64"))]
mod mmu;
#[cfg(feature = "stage")]
mod stage;
#[cfg(all(feature = "stage", any(target_arch = "arm", target_arch = "aarch64")))]
pub use stage::{BootMedia, DramStage};
#[cfg(feature = "stage")]
pub use stage::{bootblock, main_stage};

pub mod a20;
pub mod d1;
pub mod egon;
pub mod facts;
pub mod h3;
#[cfg(feature = "host")]
pub mod host;
pub mod layout;

pub use facts::{
    SunxiBoard, SunxiBoardSpec, SunxiConfig, SunxiEmulator, SunxiFirmware, SunxiSoc, SunxiSocMarker,
};
pub use layout::Layout;

#[cfg(feature = "stage")]
#[doc(hidden)]
pub use fstart_stage as stage_runtime;
#[cfg(feature = "host")]
pub use host::Plan;

/// Declare a board's stage `main`. The SRAM bootblock's `main` takes no
/// arguments: `entry!(main);`. The DRAM stage's `main` takes the handoff
/// address the bootblock passed: `entry!(main, handoff);`.
#[macro_export]
macro_rules! entry {
    ($main:path) => { $crate::stage_runtime::stage_bin!(main: $main); };
    ($main:path, handoff) => { $crate::stage_runtime::stage_bin!(main_handoff: $main); };
}
