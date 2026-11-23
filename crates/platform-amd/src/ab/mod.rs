// SPDX-License-Identifier: MIT OR Apache-2.0
//! AMD RO/A/B firmware update architecture for SP3 (Rome/Milan), RS/Siena,
//! and Zeppelin (EPYC Embedded 3000).
//!
//! ## Flash Layout (within the lower 16 MiB boot window)
//!
//! | Region | Zeppelin (MJ11-EC1) | SP3 (Tyan S8030) | Siena (Tyan S8040) | Purpose |
//! |---|---|---|---|---|
//! | PSP partition | `0x00_0000..0x30_0000` (3 MiB) | `0x00_0000..0x60_0000` (6 MiB) | `0x00_0000..0x80_0000` (8 MiB) | EFS, PSP/BIOS directories, ABL, APCB |
//! | `SLOT_STATE` | `0x30_0000..0x34_0000` (256 KiB) | `0x60_0000..0x64_0000` | `0x80_0000..0x84_0000` | Monotonic CRC-32C slot journal (2×4 KiB ping-pong) |
//! | `RW_A` | `0x34_0000..0x94_0000` (6 MiB) | `0x64_0000..0xac_0000` (4.5 MiB) | `0x84_0000..0xbc_0000` (3.5 MiB) | Signed RW FFS slot A (LZ4 RW stage + microcode + payload) |
//! | `RW_B` | `0x94_0000..0xf4_0000` (6 MiB) | `0xac_0000..0xf4_0000` (4.5 MiB) | `0xbc_0000..0xf4_0000` (3.5 MiB) | Signed RW FFS slot B |
//! | `NVRAM` | `0xf4_0000..0xf8_0000` (256 KiB) | `0xf4_0000..0xf8_0000` | `0xf4_0000..0xf8_0000` | EFI variable & option store |
//! | `RO` | `0xf8_0000..0x100_0000` (512 KiB) | `0xf8_0000..0x100_0000` | `0xf8_0000..0x100_0000` | Immutable PSP BIOS entry `0x62` RO selector |
//!
//! ## DRAM Layout (within each SoC's 16 MiB write-back early window)
//!
//! SP3 and Siena place the early window at `0x7500_0000..0x7600_0000`;
//! Zeppelin uses `0x7600_0000..0x7700_0000`. Offsets inside the 16 MiB window
//! are identical across all three SoCs:
//! - `+0x00_0000`: RO identity page tables (256 PDPTs SP3, 8 Siena, 1 Zeppelin), reused by RW.
//! - `+0xaf_0000..+0xaf_1000`: [`AB_HANDOFF_OFFSET`] — 4 KiB RO -> RW handoff page.
//! - `+0xc8_0000..+0xf8_0000`: [`AB_RW_IMAGE_OFFSET`] — RW stage load & execution region (3 MiB, entry `_start_ram`).
//! - `+0xf8_0000..+0x100_0000`: [`AB_RO_DRAM_OFFSET`] — RO reset image copied by PSP (512 KiB;
//!   `.amd.entry16` with `_sp3_ap_route` stays intact in reserved early RAM for SMU AP startup).

use crate::layout::{Layout, Region};
use crate::sp3::layout::{EARLY_REGION, IMAGE_END, ROM3};

#[cfg(any(feature = "ab-ro", feature = "stage-runtime"))]
pub mod handoff;
#[cfg(all(feature = "ab-ro", target_os = "none"))]
pub mod ro;
#[cfg(all(feature = "stage-runtime", target_os = "none"))]
pub mod rw;

#[cfg(all(feature = "stage-runtime", target_os = "none"))]
pub use handoff::{handoff, handoff_addr};

/// Whether the running stage was linked and loaded as an A/B RW stage
/// (`early_base + AB_RW_IMAGE_OFFSET..early_base + AB_RO_DRAM_OFFSET`) rather
/// than a monolithic PSP reset image (linked at `early_base + 0`).
#[cfg(all(feature = "stage-runtime", target_os = "none"))]
#[inline]
pub fn is_ab_boot() -> bool {
    let offset = ((is_ab_boot as *const () as usize) as u64) & 0xff_ffff;
    (AB_RW_IMAGE_OFFSET..AB_RO_DRAM_OFFSET).contains(&offset)
}

/// Size of the immutable RO selector stage (PSP BIOS directory entry `0x62`): 512 KiB.
pub const AB_RO_SIZE: u32 = 0x08_0000;
/// Flash offset of RO at the top of the 16 MiB half (`0xf8_0000..0x100_0000`).
pub const AB_RO_FLASH_OFFSET: u32 = 0x100_0000 - AB_RO_SIZE;

/// Offsets inside a SoC's 16 MiB early DRAM window (`early_base`).
pub const AB_HANDOFF_OFFSET: u64 = 0xaf_0000;
pub const AB_RW_IMAGE_OFFSET: u64 = 0xc8_0000;
pub const AB_RO_DRAM_OFFSET: u64 = 0x100_0000 - AB_RO_SIZE as u64;

/// DRAM load address of RO on SP3/Siena (`0x75f8_0000..0x7600_0000`, reset vector `0x75ff_fff0`).
pub const AB_RO_DRAM_BASE: u64 = IMAGE_END - AB_RO_SIZE as u64;

/// Shared EFI NVRAM / option store just below RO (256 KiB, 64 KiB aligned).
pub const AB_NVRAM_SIZE: u32 = 0x04_0000;
pub const AB_NVRAM_OFFSET: u32 = AB_RO_FLASH_OFFSET - AB_NVRAM_SIZE;

/// Dedicated 4 KiB DRAM handoff page between RO and RW on SP3/Siena (`0x75af_0000..0x75af_1000`).
///
/// Disjoint from SP3's `stack` (`0x75a0_0000..0x75a4_0000`) and `store`
/// (`0x75b0_0000..0x75c0_0000`), and disjoint from Siena's `APOB`
/// (`0x7590_0000..0x75a0_0000`) and RW image (`0x75c8_0000..0x75f8_0000`).
pub const AB_HANDOFF_ADDR: u64 = EARLY_REGION.base + AB_HANDOFF_OFFSET;

/// Fixed DRAM load & execution window for the RW stage (3 MiB below RO).
pub const AB_RW_IMAGE_BASE: u64 = EARLY_REGION.base + AB_RW_IMAGE_OFFSET;
pub const AB_RW_IMAGE_SIZE: u64 = 0x30_0000;

/// Disjoint 5 MiB early-RAM scratch window used by RO on SP3/Siena while
/// reading and SHA-256-verifying the compressed RW stage before decompressing
/// it into `[early_base + AB_RW_IMAGE_OFFSET, early_base + AB_RO_DRAM_OFFSET)`.
///
/// Lies strictly above both SP3 RO (`0x7500_0000..0x752c_0000`) and Siena RO
/// (`0x7500_0000..0x750d_0000`) and strictly below Siena's APOB (`0x7590_0000`).
pub const AB_RW_SCRATCH_BASE: u64 = 0x7530_0000;
pub const AB_RW_SCRATCH_SIZE: u64 = 0x50_0000;

/// Production capsule trust certificate (X.509 DER) the build was given
/// (`fbuild --compiler-input FSTART_CAPSULE_TRUST_CERT=cert.der`). CrabEFI
/// in the RW stage trusts it besides the board's
/// [`AbUpdateConfig::capsule_trust_certs`](crate::board::AbUpdateConfig);
/// RO never verifies capsules and does not link it.
#[cfg(all(feature = "stage-runtime", fstart_amd_capsule_trust_cert))]
pub const BUILD_CAPSULE_TRUST_CERT: Option<&[u8]> =
    Some(include_bytes!(env!("FSTART_CAPSULE_TRUST_CERT")));
#[cfg(all(feature = "stage-runtime", not(fstart_amd_capsule_trust_cert)))]
pub const BUILD_CAPSULE_TRUST_CERT: Option<&[u8]> = None;

// ---------------------------------------------------------------------------
// SP3 (Tyan S8030) flash slot geometry
// ---------------------------------------------------------------------------

pub const SP3_AB_STATE_SECTOR_0: u32 = 0x60_0000;
pub const SP3_AB_STATE_SECTOR_1: u32 = 0x60_1000;
pub const SP3_AB_SLOT_A_OFFSET: u32 = 0x64_0000;
pub const SP3_AB_SLOT_SIZE: u32 = 0x48_0000;
pub const SP3_AB_SLOT_B_OFFSET: u32 = SP3_AB_SLOT_A_OFFSET + SP3_AB_SLOT_SIZE;

// ---------------------------------------------------------------------------
// Siena (Tyan S8040) flash slot geometry
// ---------------------------------------------------------------------------

pub const SIENA_AB_STATE_SECTOR_0: u32 = 0x80_0000;
pub const SIENA_AB_STATE_SECTOR_1: u32 = 0x80_1000;
pub const SIENA_AB_SLOT_A_OFFSET: u32 = 0x84_0000;
pub const SIENA_AB_SLOT_SIZE: u32 = 0x38_0000;
pub const SIENA_AB_SLOT_B_OFFSET: u32 = SIENA_AB_SLOT_A_OFFSET + SIENA_AB_SLOT_SIZE;

// ---------------------------------------------------------------------------
// Zeppelin (Gigabyte MJ11-EC1) flash slot & DRAM geometry
// ---------------------------------------------------------------------------

pub const ZEPPELIN_EARLY_BASE: u64 = crate::zeppelin::layout::LAYOUT.early.base;
pub const ZEPPELIN_AB_RO_DRAM_BASE: u64 = ZEPPELIN_EARLY_BASE + AB_RO_DRAM_OFFSET;
pub const ZEPPELIN_AB_RW_IMAGE_BASE: u64 = ZEPPELIN_EARLY_BASE + AB_RW_IMAGE_OFFSET;
pub const ZEPPELIN_AB_HANDOFF_ADDR: u64 = ZEPPELIN_EARLY_BASE + AB_HANDOFF_OFFSET;
/// 6 MiB disjoint scratch window inside Zeppelin's `0x7600_0000..0x7700_0000`
/// early window (`0x7630_0000..0x7690_0000`).
pub const ZEPPELIN_AB_RW_SCRATCH_BASE: u64 = ZEPPELIN_EARLY_BASE + 0x30_0000;
pub const ZEPPELIN_AB_RW_SCRATCH_SIZE: u64 = 0x60_0000;

pub const ZEPPELIN_AB_STATE_SECTOR_0: u32 = 0x30_0000;
pub const ZEPPELIN_AB_STATE_SECTOR_1: u32 = 0x30_1000;
pub const ZEPPELIN_AB_SLOT_A_OFFSET: u32 = 0x34_0000;
pub const ZEPPELIN_AB_SLOT_SIZE: u32 = 0x60_0000;
pub const ZEPPELIN_AB_SLOT_B_OFFSET: u32 = ZEPPELIN_AB_SLOT_A_OFFSET + ZEPPELIN_AB_SLOT_SIZE;

// ---------------------------------------------------------------------------
// RO & RW stage DRAM layouts (linked through amd_psp_reset.S / amd_ab_rw.ld)
// ---------------------------------------------------------------------------

/// SP3 RO selector stage layout: 512 KiB image at `0x75f8_0000..0x7600_0000`,
/// 256 PDPTs at `0x7500_0000` (matching SP3 RW's page table reservation),
/// small scratch BSS/heap/stack at `0x7520_0000..0x752c_0000`.
pub const SP3_RO_LAYOUT: Layout = Layout {
    early: Region::new(EARLY_REGION.base, IMAGE_END - EARLY_REGION.base),
    page_tables: EARLY_REGION.base,
    pdpts: 256,
    data: Region::new(0x7520_0000, 0x4_0000),
    heap: Region::new(0x7524_0000, 0x4_0000),
    stack: Region::new(0x7528_0000, 0x4_0000),
    store: None,
    image: Region::new(AB_RO_DRAM_BASE, AB_RO_SIZE as u64),
    flash: ROM3,
    ffs: None,
}
.check();

/// Siena RO selector stage layout: 512 KiB image at `0x75f8_0000..0x7600_0000`,
/// 8 PDPTs at `0x7500_0000` (matching Siena RW's page table reservation),
/// small scratch BSS/heap/stack at `0x7501_0000..0x750d_0000` (well below
/// Siena's APOB at `0x7590_0000`).
pub const SIENA_RO_LAYOUT: Layout = Layout {
    early: Region::new(EARLY_REGION.base, IMAGE_END - EARLY_REGION.base),
    page_tables: EARLY_REGION.base,
    pdpts: 8,
    data: Region::new(0x7501_0000, 0x4_0000),
    heap: Region::new(0x7505_0000, 0x4_0000),
    stack: Region::new(0x7509_0000, 0x4_0000),
    store: None,
    image: Region::new(AB_RO_DRAM_BASE, AB_RO_SIZE as u64),
    flash: Region::new(fstart_amdfw_format::ROM2_BASE, 0x100_0000),
    ffs: None,
}
.check();

/// Zeppelin RO selector stage layout: 512 KiB image at `0x76f8_0000..0x7700_0000`,
/// 1 PDPT at `0x7600_0000` (matching Zeppelin RW's page table reservation),
/// small scratch BSS/heap/stack at `0x7601_0000..0x760d_0000`.
pub const ZEPPELIN_RO_LAYOUT: Layout = Layout {
    early: Region::new(ZEPPELIN_EARLY_BASE, 0x100_0000),
    page_tables: ZEPPELIN_EARLY_BASE,
    pdpts: 1,
    data: Region::new(ZEPPELIN_EARLY_BASE + 0x01_0000, 0x4_0000),
    heap: Region::new(ZEPPELIN_EARLY_BASE + 0x05_0000, 0x4_0000),
    stack: Region::new(ZEPPELIN_EARLY_BASE + 0x09_0000, 0x4_0000),
    store: None,
    image: Region::new(ZEPPELIN_AB_RO_DRAM_BASE, AB_RO_SIZE as u64),
    flash: Region::new(fstart_amdfw_format::ROM2_BASE, 0x100_0000),
    ffs: None,
}
.check();

/// Zeppelin RW stage base layout: keeps Zeppelin's `0x7600_0000..0x7700_0000`
/// early window, page tables, data, and 8 MiB heap, placing the 1 MiB stack at
/// `0x76b0_0000..0x76c0_0000` (disjoint from the handoff page at `0x76af_0000`
/// and the 3 MiB RW image at `0x76c8_0000..0x76f8_0000`).
pub const ZEPPELIN_RW_BASE_LAYOUT: Layout = Layout {
    early: Region::new(ZEPPELIN_EARLY_BASE, 0x100_0000),
    page_tables: ZEPPELIN_EARLY_BASE,
    pdpts: 1,
    data: crate::zeppelin::layout::LAYOUT.data,
    heap: crate::zeppelin::layout::LAYOUT.heap,
    stack: Region::new(ZEPPELIN_EARLY_BASE + 0xb0_0000, 0x10_0000),
    store: None,
    image: Region::new(ZEPPELIN_AB_RW_IMAGE_BASE, AB_RW_IMAGE_SIZE),
    flash: Region::new(fstart_amdfw_format::ROM2_BASE, 0x100_0000),
    ffs: None,
}
.check();

// Compile-time invariants covering both flash and DRAM layouts.
const _: () = {
    // Flash geometry: PSP -> SLOT_STATE -> RW_A -> RW_B -> NVRAM -> RO == 16 MiB.
    assert!(AB_RO_FLASH_OFFSET + AB_RO_SIZE == 0x100_0000);
    assert!(AB_NVRAM_OFFSET + AB_NVRAM_SIZE == AB_RO_FLASH_OFFSET);
    // 64 KiB alignment for FCH RomProtect ranges.
    assert!(SP3_AB_STATE_SECTOR_0.is_multiple_of(0x1_0000));
    assert!(SIENA_AB_STATE_SECTOR_0.is_multiple_of(0x1_0000));
    assert!(ZEPPELIN_AB_STATE_SECTOR_0.is_multiple_of(0x1_0000));
    assert!(AB_NVRAM_OFFSET.is_multiple_of(0x1_0000));
    assert!(AB_RO_FLASH_OFFSET.is_multiple_of(0x1_0000));
    // SP3 slots fit cleanly between PSP (0x60_0000) and NVRAM (0xf4_0000).
    assert!(SP3_AB_STATE_SECTOR_0 == crate::sp3::layout::FFS_OFFSET);
    assert!(SP3_AB_STATE_SECTOR_1 == SP3_AB_STATE_SECTOR_0 + 0x1000);
    assert!(SP3_AB_SLOT_A_OFFSET >= SP3_AB_STATE_SECTOR_1 + 0x1000);
    assert!(SP3_AB_SLOT_B_OFFSET + SP3_AB_SLOT_SIZE == AB_NVRAM_OFFSET);
    // Siena slots fit cleanly between PSP (0x80_0000) and NVRAM (0xf4_0000).
    assert!(SIENA_AB_STATE_SECTOR_0 == crate::siena::PSP_PARTITION_END);
    assert!(SIENA_AB_STATE_SECTOR_1 == SIENA_AB_STATE_SECTOR_0 + 0x1000);
    assert!(SIENA_AB_SLOT_A_OFFSET >= SIENA_AB_STATE_SECTOR_1 + 0x1000);
    assert!(SIENA_AB_SLOT_B_OFFSET + SIENA_AB_SLOT_SIZE == AB_NVRAM_OFFSET);
    // Zeppelin slots fit cleanly between PSP (0x29_4000 <= 0x30_0000) and NVRAM (0xf4_0000).
    assert!(ZEPPELIN_AB_STATE_SECTOR_0 >= crate::zeppelin::layout::PSP_PARTITION_END);
    assert!(ZEPPELIN_AB_STATE_SECTOR_1 == ZEPPELIN_AB_STATE_SECTOR_0 + 0x1000);
    assert!(ZEPPELIN_AB_SLOT_A_OFFSET >= ZEPPELIN_AB_STATE_SECTOR_1 + 0x1000);
    assert!(ZEPPELIN_AB_SLOT_B_OFFSET + ZEPPELIN_AB_SLOT_SIZE == AB_NVRAM_OFFSET);
    // DRAM: 16 MiB-aligned early windows so `handoff_addr()` derives the window cleanly.
    assert!(EARLY_REGION.base.is_multiple_of(0x100_0000));
    assert!(ZEPPELIN_EARLY_BASE.is_multiple_of(0x100_0000));
    // SP3/Siena DRAM: RW image lies below RO, above SP3 store and Siena APOB & handoff.
    assert!(AB_RW_IMAGE_BASE + AB_RW_IMAGE_SIZE == AB_RO_DRAM_BASE);
    assert!(AB_HANDOFF_ADDR >= crate::sp3::layout::LAYOUT.stack.end());
    assert!(AB_HANDOFF_ADDR + 0x1000 <= crate::sp3::layout::LAYOUT.store.unwrap().base);
    assert!(crate::sp3::layout::LAYOUT.store.unwrap().end() <= AB_RW_IMAGE_BASE);
    assert!(AB_HANDOFF_ADDR >= crate::siena::LAYOUT.stack.end());
    assert!(AB_HANDOFF_ADDR >= 0x75a0_0000); // Siena APOB ends at 0x75a0_0000
    assert!(AB_HANDOFF_ADDR + 0x1000 <= AB_RW_IMAGE_BASE);
    // Zeppelin DRAM: RW image lies below RO, above RW stack, handoff, and heap.
    assert!(ZEPPELIN_AB_RW_IMAGE_BASE + AB_RW_IMAGE_SIZE == ZEPPELIN_AB_RO_DRAM_BASE);
    assert!(ZEPPELIN_AB_HANDOFF_ADDR >= ZEPPELIN_RW_BASE_LAYOUT.heap.end());
    assert!(ZEPPELIN_AB_HANDOFF_ADDR + 0x1000 <= ZEPPELIN_RW_BASE_LAYOUT.stack.base);
    assert!(ZEPPELIN_RW_BASE_LAYOUT.stack.end() <= ZEPPELIN_AB_RW_IMAGE_BASE);
    // Disjoint RO decompression scratch windows.
    assert!(AB_RW_SCRATCH_BASE >= SP3_RO_LAYOUT.stack.end());
    assert!(AB_RW_SCRATCH_BASE >= SIENA_RO_LAYOUT.stack.end());
    assert!(AB_RW_SCRATCH_BASE + AB_RW_SCRATCH_SIZE <= 0x7590_0000);
    assert!(AB_RW_SCRATCH_SIZE >= SP3_AB_SLOT_SIZE as u64);
    assert!(AB_RW_SCRATCH_SIZE >= SIENA_AB_SLOT_SIZE as u64);
    assert!(ZEPPELIN_AB_RW_SCRATCH_BASE >= ZEPPELIN_RO_LAYOUT.stack.end());
    assert!(ZEPPELIN_AB_RW_SCRATCH_BASE + ZEPPELIN_AB_RW_SCRATCH_SIZE <= ZEPPELIN_AB_HANDOFF_ADDR);
    assert!(ZEPPELIN_AB_RW_SCRATCH_SIZE >= ZEPPELIN_AB_SLOT_SIZE as u64);
    // Deferred UEFI variable buffers must survive retaining warm resets across
    // RO execution without overlapping RO scratch, handoff, stack, or RW image.
    assert!(crate::sp3::layout::DEFERRED_BUFFER.base >= AB_HANDOFF_ADDR + 0x1000);
    assert!(crate::sp3::layout::DEFERRED_BUFFER.end() <= AB_RW_IMAGE_BASE);
    assert!(crate::siena::DEFERRED_BUFFER.base >= AB_RW_SCRATCH_BASE + AB_RW_SCRATCH_SIZE);
    assert!(crate::siena::DEFERRED_BUFFER.end() <= 0x7590_0000);
    assert!(
        crate::zeppelin::layout::DEFERRED_BUFFER.base
            >= ZEPPELIN_AB_RW_SCRATCH_BASE + ZEPPELIN_AB_RW_SCRATCH_SIZE
    );
    assert!(crate::zeppelin::layout::DEFERRED_BUFFER.end() <= ZEPPELIN_AB_HANDOFF_ADDR);
};

/// Select a 64-byte lower-half probe offset and expected bytes for SPI100
/// `Flash::new` address-mode verification.
///
/// Probes `Slot::A` -> `Slot::B` -> lower-half EFS (`0x02_0000`) rather than
/// `AB_RO_FLASH_OFFSET` (`0xf8_0000`) so any 3-byte/4-byte addressing mismatch
/// against flash contents in the upper 16 MiB of a 32 MiB SPI part is caught
/// cleanly before any SPI write occurs.
#[cfg(all(any(feature = "ab-ro", feature = "stage-runtime"), target_os = "none"))]
pub(crate) fn lower_half_probe(
    layout: fstart_ffs::slot_state::SlotLayout,
    rom_window_base: u64,
) -> (u32, [u8; 64]) {
    use fstart_core::services::BootMedia;
    use fstart_core::services::boot_media::MemoryMapped;
    use fstart_ffs::slot_state::Slot;

    const EFS_OFFSET: u32 = 0x02_0000;
    const LOWER_HALF_SIZE: usize = 0x100_0000;

    // SAFETY: lower 16 MiB ROM window is identity-mapped read-only flash.
    let window = unsafe { MemoryMapped::from_raw_addr(rom_window_base, LOWER_HALF_SIZE) };
    let candidates = [
        layout.extent(Slot::A).map(|e| e.offset),
        layout.extent(Slot::B).map(|e| e.offset),
        Some(EFS_OFFSET),
    ];
    let mut fallback = [0u8; 64];
    for offset in candidates.into_iter().flatten() {
        let mut buf = [0u8; 64];
        if window.read_at(offset as usize, &mut buf).is_ok() {
            if !buf.iter().all(|&b| b == 0xff) && !buf.iter().all(|&b| b == 0x00) {
                return (offset, buf);
            }
            if offset == EFS_OFFSET {
                fallback = buf;
            }
        }
    }
    (EFS_OFFSET, fallback)
}

#[cfg(all(feature = "stage-runtime", target_os = "none"))]
pub(crate) fn tpm_err_parts(err: fstart_driver_tpm::Error) -> (&'static str, u32) {
    match err {
        fstart_driver_tpm::Error::Timeout => ("timeout", 0),
        fstart_driver_tpm::Error::Locality => ("locality", 0),
        fstart_driver_tpm::Error::Protocol => ("protocol", 0),
        fstart_driver_tpm::Error::Response => ("response", 0),
        fstart_driver_tpm::Error::Code(code) => ("code", code),
    }
}

#[cfg(feature = "host")]
pub mod host {
    extern crate std;
    use super::*;
    use crate::layout::Layout;
    use fstart_core::layout::RegionKind;
    use fstart_image_build::{
        amd::reset::RwLayout, capsule::AbSlotLayout, elf::Expectations, layout::EncodedLayout,
        plan::Span,
    };
    use std::string::String;

    const fn span(r: Region) -> Span {
        Span {
            base: r.base,
            size: r.size,
        }
    }

    pub const fn sp3_slot_layout() -> AbSlotLayout {
        AbSlotLayout::RoAB {
            state_sector_0: SP3_AB_STATE_SECTOR_0,
            state_sector_1: SP3_AB_STATE_SECTOR_1,
            slot_a_offset: SP3_AB_SLOT_A_OFFSET,
            slot_a_size: SP3_AB_SLOT_SIZE,
            slot_b_offset: SP3_AB_SLOT_B_OFFSET,
            slot_b_size: SP3_AB_SLOT_SIZE,
        }
    }

    pub const fn siena_slot_layout() -> AbSlotLayout {
        AbSlotLayout::RoAB {
            state_sector_0: SIENA_AB_STATE_SECTOR_0,
            state_sector_1: SIENA_AB_STATE_SECTOR_1,
            slot_a_offset: SIENA_AB_SLOT_A_OFFSET,
            slot_a_size: SIENA_AB_SLOT_SIZE,
            slot_b_offset: SIENA_AB_SLOT_B_OFFSET,
            slot_b_size: SIENA_AB_SLOT_SIZE,
        }
    }

    pub const fn zeppelin_slot_layout() -> AbSlotLayout {
        AbSlotLayout::RoAB {
            state_sector_0: ZEPPELIN_AB_STATE_SECTOR_0,
            state_sector_1: ZEPPELIN_AB_STATE_SECTOR_1,
            slot_a_offset: ZEPPELIN_AB_SLOT_A_OFFSET,
            slot_a_size: ZEPPELIN_AB_SLOT_SIZE,
            slot_b_offset: ZEPPELIN_AB_SLOT_B_OFFSET,
            slot_b_size: ZEPPELIN_AB_SLOT_SIZE,
        }
    }

    /// Build the [`RwLayout`] link contract for an AMD RW stage derived from
    /// its SoC's base [`Layout`] (reusing RO's page tables and early RAM, with
    /// the stage binary placed at `early.base + AB_RW_IMAGE_OFFSET`..`early.base + AB_RO_DRAM_OFFSET`).
    pub const fn rw_link_layout(base: &Layout) -> RwLayout {
        let rw_base = base.early.base + AB_RW_IMAGE_OFFSET;
        RwLayout {
            image: Span {
                base: rw_base,
                size: AB_RW_IMAGE_SIZE,
            },
            early: Span {
                base: base.early.base,
                size: AB_RW_IMAGE_OFFSET,
            },
            pages: span(base.pages()),
            data: span(base.data),
            heap: span(base.heap),
            stack: span(base.stack),
        }
    }

    pub fn rw_descriptor(base: &Layout) -> Result<EncodedLayout, String> {
        let extra: std::vec::Vec<_> = [
            Some(span(base.flash).region(RegionKind::Flash)),
            base.store
                .map(|store| span(store).region(RegionKind::FirmwareStore)),
        ]
        .into_iter()
        .flatten()
        .collect();
        rw_link_layout(base).descriptor(&extra)
    }

    pub fn rw_linker_script(base: &Layout) -> Result<String, String> {
        rw_link_layout(base).linker_script(&rw_descriptor(base)?)
    }

    pub fn rw_expectations(base: &Layout) -> Result<Expectations, String> {
        rw_link_layout(base).expectations(&rw_descriptor(base)?)
    }
}
