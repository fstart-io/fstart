// SPDX-License-Identifier: MIT OR Apache-2.0
//! Intel XIP RO/A/B firmware update support (`ro -> romstage -> postcar -> ramstage`).
//!
//! Unlike platforms where `RW_A`/`RW_B` execute only after DRAM init, Intel
//! platforms initialize DRAM in an updatable pre-RAM XIP `romstage` running
//! from Cache-as-RAM (CAR). To keep `RW_A` and `RW_B` 100% byte-identical
//! (so a single signed RW slot image can be flashed into either slot and
//! copied verbatim between slots without relinking), `ro` verifies the active
//! slot's uncompressed 4 KiB-aligned `romstage` in place, builds 4 KiB
//! read-only page-table aliases in the first 16 KiB of CAR mapping fixed VA
//! [`ROMSTAGE_XIP_VADDR`] to the active slot's physical MMIO address, writes
//! [`handoff::IntelAbCarHandoff`] in the next 4 KiB of CAR, and jumps to
//! `_start_romstage`.

/// Offset inside CAR of the 16 KiB `XipAliasTables` (4 x 4 KiB pages).
pub const CAR_ALIAS_TABLES_OFFSET: u64 = 0x0000;
/// Offset inside CAR of the 4 KiB `IntelAbCarHandoff` record.
pub const CAR_HANDOFF_OFFSET: u64 = 0x4000;
/// Total CAR prefix reserved across `ro -> romstage` (`XipAliasTables` + handoff).
pub const CAR_RESERVED_PREFIX: u64 = 0x5000;

/// Fixed 2 MiB-aligned virtual address window at which XIP `romstage` is linked.
/// Lies within +/-2 GiB of CAR (`0xfe00_0000`) for small-model PIC/RIP-relative code
/// and avoids all Bay Trail MMIO ranges (`0xfed0_0000..`, `0xfec0_0000..`, `0xfee0_0000..`).
pub const ROMSTAGE_XIP_VADDR: u64 = 0xfe40_0000;
/// Capacity of the XIP `romstage` virtual alias window (1 PDE = 2 MiB = 512 x 4 KiB).
pub const ROMSTAGE_XIP_SIZE: u64 = 0x0020_0000;

/// Stack budget for `ro` inside writable CAR (`CAR_BASE + 0x5000 .. CAR_END`).
pub const RO_STACK_SIZE: u64 = 0x4000;
/// Stack budget for `romstage` inside writable CAR (`CAR_BASE + 0x5000 .. CAR_END`).
pub const ROMSTAGE_STACK_SIZE: u64 = 0x3000;

#[cfg(feature = "stage")]
pub mod handoff;
#[cfg(all(feature = "bundle-ro", target_arch = "x86_64"))]
pub mod ro;
#[cfg(all(feature = "bundle-romstage", target_arch = "x86_64"))]
pub mod romstage;
#[cfg(all(feature = "ramstage", target_arch = "x86_64"))]
pub mod rw;
