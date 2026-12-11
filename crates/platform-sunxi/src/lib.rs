//! Fixed Allwinner sunxi platform flows.
//!
//! Board policy is static POD data. Each SoC exports the phases of its SRAM
//! bootblock and its DRAM stage; the board's `main`s call them.

#![no_std]

#[cfg(feature = "payload-uefi")]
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
    /// `<soc> mainstage: N MiB DRAM`, once DRAM is sized.
    pub const MIB_DRAM: &str = "MiB DRAM";
    /// `sunxi: invalid mainstage memory policy`.
    pub const INVALID_MEMORY_POLICY: &str = "invalid mainstage memory policy";
    /// The Linux payload's first step; a halt build never logs it.
    pub const LINUX_FIRST_STEP: &str = "FFS mount";
}

/// How the FFS stores what this platform's stages load. The host plan
/// compresses each image with its constant and the stage loading it passes
/// `codec` of the same constant, so a stage links only the decoders it uses.
pub mod compression {
    use fstart_core::Compression;
    /// The DRAM stage, loaded by the SRAM bootblock: stored, so the
    /// bootblock links no decoder.
    pub const MAIN_STAGE: Compression = Compression::None;
    /// The payload's files, loaded by the DRAM stage. Stored: LZ4 through
    /// the block-backed boot media reads byte by byte and is far slower
    /// than the larger flat read.
    pub const PAYLOAD: Compression = Compression::None;
}

#[cfg(all(feature = "stage", target_arch = "arm"))]
pub mod fel;
#[cfg(all(feature = "stage", target_arch = "aarch64"))]
mod mmu;
#[cfg(feature = "stage")]
mod stage;
#[cfg(all(
    feature = "stage",
    feature = "payload-linux",
    any(target_arch = "arm", target_arch = "aarch64")
))]
pub use stage::LinuxPayload;
#[cfg(all(feature = "stage", any(target_arch = "arm", target_arch = "aarch64")))]
pub use stage::{BootMedia, DramStage};

pub mod a20;
pub mod d1;
pub mod egon;
pub mod facts;
pub mod h3;
#[cfg(feature = "host")]
pub mod host;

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
