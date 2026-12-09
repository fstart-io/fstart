// SPDX-License-Identifier: MIT OR Apache-2.0
//! Generic Intel XIP RO/A/B firmware update support.
//!
//! Supported on 64-bit Intel platforms that do not opt out via
//! [`crate::IntelPlatform::AB_OPT_OUT`] / [`crate::facts::BoardFacts::ab_opt_out`]
//! (`CAR_SIZE >= 64 KiB`, `SPIBAR` range protection + deferred SPI lockdown,
//! with Intel FIT placed in immutable RO when [`crate::IntelPlatform::FIT`] is set):
//! - **RO** ([`ro`]): immutable top-aligned bootblock in CAR; installs
//!   CAR-resident [`XipAliasTables`] at entry (guarding RO's stack and keeping
//!   journal writes off flash page walks), verifies `SLOT_STATE`, TPM2 floor,
//!   and RW `Root`/`Romstage` digest, maps [`XIP_ALIAS_VADDR`] to the selected
//!   slot's `romstage`, writes [`fstart_stage::slot::ActiveSlotHandoff`] into
//!   CAR, enables `CR0.WP`, and jumps to `_start_romstage` with the handoff
//!   address in `%rdi`.
//! - **RW `romstage`** ([`romstage`]): runs XIP at [`XIP_ALIAS_VADDR`], trains
//!   DRAM, copies [`ActiveSlotHandoff`] into `fstart_store`
//!   ([`fstart_store::tag::SLOT_HANDOFF`]), publishes the active slot's
//!   `LocatorBlock` (so `ramstage` MP init applies updatable microcode after
//!   CAR teardown), loads `postcar`, and stashes `restore_cr3` so `postcar`
//!   restores ROM's identity page tables before CAR teardown.
//! - **RW `ramstage`** ([`rw`]): reopens [`RwSession`] from `fstart_store`,
//!   bounds `mrc-cache`/`varstore` against RO's authoritative layout, and
//!   delegates capsule/trial confirmation + lockdown to
//!   [`fstart_payload::ab::boot`].

#[cfg(feature = "ab-ro")]
pub mod ro;
#[cfg(feature = "bundle-bootblock")]
pub mod romstage;
#[cfg(feature = "ramstage")]
pub mod rw;

use zerocopy::byteorder::{LE, U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

/// Fixed 2 MiB-aligned virtual address strictly above 4 GiB where RO aliases
/// the selected RW slot's uncompressed `romstage` for XIP execution.
///
/// Above 4 GiB, this window never overlaps 32-bit MMIO, PCIe ECAM, CAR, or
/// memory-mapped SPI flash, and restoring RO's identity CR3 in `postcar`
/// unmaps it automatically.
pub const XIP_ALIAS_VADDR: u64 = 0x1_0000_0000;

/// Size of the `XipAliasTables` buffer at the base of CAR (6 × 4 KiB = 24 KiB).
pub const CAR_PREFIX_TABLES_SIZE: u64 = 6 * 4096;

/// Size of the read-only CAR handoff page immediately after `XipAliasTables` (4 KiB).
pub const CAR_PREFIX_HANDOFF_SIZE: u64 = 4096;

/// Size of the not-present guard page immediately below writable CAR stack (4 KiB).
pub const CAR_PREFIX_GUARD_SIZE: u64 = 4096;

/// Total reserved CAR prefix (`XipAliasTables` + `ActiveSlotHandoff` + guard page = 32 KiB).
pub const CAR_RESERVED_PREFIX: u64 =
    CAR_PREFIX_TABLES_SIZE + CAR_PREFIX_HANDOFF_SIZE + CAR_PREFIX_GUARD_SIZE;

/// Platform-private tail stored inside [`fstart_stage::slot::ActiveSlotHandoff::platform_tail`].
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned,
)]
#[repr(C)]
pub struct IntelTail {
    /// RO's immutable ROM identity CR3, restored by `postcar` before CAR teardown.
    pub restore_cr3: U64<LE>,
    /// Physical SPI flash chip size in bytes.
    pub flash_size: U32<LE>,
    /// Physical SPI offset of the RO bank (authoritative, from RO).
    pub ro_offset: U32<LE>,
    /// Byte length of the RO bank (authoritative, from RO).
    pub ro_size: U32<LE>,
    /// Reserved zero bytes (pads to 64 bytes).
    pub _reserved: [u8; 44],
}

const _: () = assert!(core::mem::size_of::<IntelTail>() == 64);

/// Convert a physical SPI flash offset to its top-aligned 4 GiB memory-mapped
/// physical address.
#[must_use]
pub const fn rom_phys_addr(flash_size: u32, spi_offset: u32) -> u64 {
    (1u64 << 32) - (flash_size as u64) + (spi_offset as u64)
}
