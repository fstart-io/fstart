// SPDX-License-Identifier: MIT OR Apache-2.0
//! Wire-safe handoff structures for Intel XIP RO/A/B boots:
//!
//! 1. [`IntelAbCarHandoff`]: written by `ro` at `CAR_BASE + 0x4000` and
//!    consumed by XIP `romstage` before CAR teardown.
//! 2. [`IntelAbStoreHandoff`]: persisted by `romstage` into `fstart_store`
//!    under `fstart_store::tag::SLOT_HANDOFF` before CAR teardown and consumed
//!    by `ramstage` for trial confirmation and SPI lockdown.

use fstart_core::ffs::trust::TRUST_SIZE;
use fstart_stage::slot::ActiveSlotHandoff;
use zerocopy::byteorder::{LE, U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

pub const CAR_HANDOFF_MAGIC: [u8; 4] = *b"INAB";
pub const CAR_HANDOFF_VERSION: u32 = 1;

pub const STORE_HANDOFF_MAGIC: [u8; 4] = *b"INSB";
pub const STORE_HANDOFF_VERSION: u32 = 1;

/// Encoded size of [`fstart_ffs::root::BootstrapDescriptor`] (fixed wire format).
pub const BOOTSTRAP_DESCRIPTOR_SIZE: usize = 160;
/// Encoded size of [`fstart_ffs::root::DirectoryRef`] (fixed wire format).
pub const DIRECTORY_REF_SIZE: usize = 64;

/// CAR-resident handoff written by `ro` at `CAR_BASE + CAR_HANDOFF_OFFSET`
/// (`0xfe00_4000` on Bay Trail) and consumed by XIP `romstage`.
#[derive(Clone, Copy, Debug, FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned)]
#[repr(C)]
pub struct IntelAbCarHandoff {
    pub magic: [u8; 4],
    pub version: U32<LE>,
    /// Physical CR3 of RO's immutable ROM page tables (`_rom_page_tables`).
    /// Passed to `postcar` in `PostcarMtrrStash::restore_cr3` so `_start_postcar`
    /// switches away from CAR-resident `XipAliasTables` before `_car_teardown`.
    pub ro_cr3: U64<LE>,
    /// Active RW slot base in CPU MMIO (`firmware_base + active_slot.offset`).
    pub slot_mmio_base: U64<LE>,
    /// Active RW slot size in bytes.
    pub slot_size: U32<LE>,
    /// Physical SPI offset of the BIOS region (`FREG1` base, e.g. `0x40_0000`).
    pub bios_flash_offset: U32<LE>,
    /// Time spent in RO verification (microseconds).
    pub ro_verify_us: U64<LE>,
    /// Nonzero if RO probed and locked a TPM 2.0 rollback floor.
    pub tpm_present: u8,
    pub reserved: [u8; 7],
    /// Monotonic rollback floor read from TPM 2.0 (0 if `!tpm_present`).
    pub tpm_floor: U64<LE>,
    /// Image family UUID from RO's verified `Root`.
    pub image_family: [u8; 16],
    /// Security version from RO's verified `Root`.
    pub security_version: U64<LE>,
    /// Verified `BootstrapRole::Postcar` descriptor from `Root`.
    pub postcar_descriptor: [u8; BOOTSTRAP_DESCRIPTOR_SIZE],
    /// Verified `DirectoryRef` from `Root`.
    pub directory_ref: [u8; DIRECTORY_REF_SIZE],
    /// Slot selection + trial/sync state handed to `ramstage`.
    pub slot: ActiveSlotHandoff,
    /// Build-patched `TrustBlock` copied from immutable RO flash.
    pub trust_bytes: [u8; TRUST_SIZE],
}

const _: () = assert!(core::mem::size_of::<IntelAbCarHandoff>() <= 4096);

impl IntelAbCarHandoff {
    pub fn valid(&self, firmware_base: u64, bios_size: u32, ab: &crate::facts::AbConfig) -> bool {
        if self.magic != CAR_HANDOFF_MAGIC || self.version.get() != CAR_HANDOFF_VERSION {
            return false;
        }
        let ro_cr3 = self.ro_cr3.get();
        let ro_base = match firmware_base.checked_add(u64::from(ab.ro_offset(bios_size))) {
            Some(base) => base,
            None => return false,
        };
        let ro_end = match firmware_base.checked_add(u64::from(bios_size)) {
            Some(end) => end,
            None => return false,
        };
        if !ro_cr3.is_multiple_of(4096) || ro_cr3 < ro_base || ro_cr3 >= ro_end {
            return false;
        }
        let slot_a = firmware_base.checked_add(u64::from(ab.slot_a_offset));
        let slot_b = firmware_base.checked_add(u64::from(ab.slot_b_offset));
        let mmio = self.slot_mmio_base.get();
        let size = self.slot_size.get();
        (Some(mmio) == slot_a && size == ab.slot_a_size)
            || (Some(mmio) == slot_b && size == ab.slot_b_size)
    }
}

/// DRAM-store handoff persisted by `romstage` under `fstart_store::tag::SLOT_HANDOFF`
/// and read by `ramstage` after CAR teardown.
#[derive(Clone, Copy, Debug, FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned)]
#[repr(C)]
pub struct IntelAbStoreHandoff {
    pub magic: [u8; 4],
    pub version: U32<LE>,
    /// Physical SPI offset of the BIOS region (`FREG1` base).
    pub bios_flash_offset: U32<LE>,
    /// Active RW slot size in bytes.
    pub slot_size: U32<LE>,
    /// Active RW slot base in CPU MMIO.
    pub slot_mmio_base: U64<LE>,
    /// Time spent in RO verification (microseconds).
    pub ro_verify_us: U64<LE>,
    /// Nonzero if RO probed and locked a TPM 2.0 rollback floor.
    pub tpm_present: u8,
    pub reserved: [u8; 7],
    /// Monotonic rollback floor read from TPM 2.0 (0 if `!tpm_present`).
    pub tpm_floor: U64<LE>,
    /// Slot selection + trial/sync state.
    pub slot: ActiveSlotHandoff,
    /// Build-patched `TrustBlock` copied from immutable RO flash.
    pub trust_bytes: [u8; TRUST_SIZE],
}

impl IntelAbStoreHandoff {
    pub fn from_car(car: &IntelAbCarHandoff) -> Self {
        Self {
            magic: STORE_HANDOFF_MAGIC,
            version: U32::new(STORE_HANDOFF_VERSION),
            bios_flash_offset: car.bios_flash_offset,
            slot_size: car.slot_size,
            slot_mmio_base: car.slot_mmio_base,
            ro_verify_us: car.ro_verify_us,
            tpm_present: car.tpm_present,
            reserved: [0; 7],
            tpm_floor: car.tpm_floor,
            slot: car.slot,
            trust_bytes: car.trust_bytes,
        }
    }

    pub fn valid(&self, firmware_base: u64, ab: &crate::facts::AbConfig) -> bool {
        if self.magic != STORE_HANDOFF_MAGIC || self.version.get() != STORE_HANDOFF_VERSION {
            return false;
        }
        let slot_a = firmware_base.checked_add(u64::from(ab.slot_a_offset));
        let slot_b = firmware_base.checked_add(u64::from(ab.slot_b_offset));
        let mmio = self.slot_mmio_base.get();
        let size = self.slot_size.get();
        (Some(mmio) == slot_a && size == ab.slot_a_size)
            || (Some(mmio) == slot_b && size == ab.slot_b_size)
    }
}
