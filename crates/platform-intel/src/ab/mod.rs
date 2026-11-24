// SPDX-License-Identifier: MIT OR Apache-2.0
//! Intel XIP RO/A/B firmware update support (`ro -> romstage -> postcar -> ramstage`).
//!
//! Scoped to native 64-bit long-mode Intel platforms with tight CAR (such as
//! Bay Trail / Silvermont, where 64 KiB CAR cannot hold an ~96 KiB `romstage`
//! and NEM raises `#UD` on dirty CAR instruction fetch). To keep `RW_A` and
//! `RW_B` 100% byte-identical, `ro` verifies the active slot's uncompressed
//! 4 KiB-aligned/padded `romstage` in place, builds 4 KiB read-only page-table
//! aliases in `CAR_BASE + 0x0000..0x6000` mapping per-platform
//! `IntelPlatform::XIP_ALIAS_VADDR` (default `0x1_0000_0000`, strictly above
//! 4 GiB) to the active slot's physical MMIO address, marks the CAR prefix
//! (`0x0000..0x7000`) read-only with a not-present guard page at `0x7000`,
//! writes [`handoff::IntelAbCarHandoff`] at `CAR_BASE + 0x6000`, sets
//! `CR0.WP=1`, and jumps to `_start_romstage`.

/// Offset inside CAR of the 24 KiB `XipAliasTables` (6 x 4 KiB pages, read-only).
pub const CAR_ALIAS_TABLES_OFFSET: u64 = 0x0000;
/// Offset inside CAR of the 4 KiB `IntelAbCarHandoff` record (read-only).
pub const CAR_HANDOFF_OFFSET: u64 = 0x6000;
/// Size of the read-only CAR prefix (`XipAliasTables` + `IntelAbCarHandoff`).
pub const CAR_RO_PREFIX_SIZE: u64 = 0x7000;
/// Offset inside CAR of the 4 KiB not-present guard page below writable CAR.
pub const CAR_GUARD_PAGE_OFFSET: u64 = 0x7000;
/// Total CAR prefix reserved across `ro -> romstage` (tables + handoff + guard).
pub const CAR_RESERVED_PREFIX: u64 = 0x8000;

/// Capacity of the XIP `romstage` virtual alias window (1 PDE = 2 MiB = 512 x 4 KiB).
pub const ROMSTAGE_XIP_SIZE: u64 = 0x0020_0000;

/// Stack budget for `ro` inside writable CAR (`CAR_BASE + 0x8000 .. CAR_END`).
pub const RO_STACK_SIZE: u64 = 0x4000;
/// Stack budget for `romstage` inside writable CAR (`CAR_BASE + 0x8000 .. CAR_END`).
pub const ROMSTAGE_STACK_SIZE: u64 = 0x3000;

#[cfg(feature = "stage")]
pub mod handoff;
#[cfg(all(feature = "bundle-ro", target_arch = "x86_64"))]
pub mod ro;
#[cfg(all(feature = "bundle-romstage", target_arch = "x86_64"))]
pub mod romstage;
#[cfg(all(feature = "ramstage", target_arch = "x86_64"))]
pub mod rw;
