//! SP3 DRAM and SPI flash layout (BIOS directory entry `0x62` ends at `0x7600_0000`; MTRR 7 caches `0x7500_0000..0x7600_0000`).

use crate::layout::{Layout, Region};

/// One flash half (16 MiB), the unit an EFS describes in the dual layout.
pub const HALF_SIZE: u64 = 16 << 20;
/// ROM2: the 16 MiB flash page `SPIx5C` selects, below 4 GiB.
pub const ROM2: Region = Region::new(fstart_amdfw_format::ROM2_BASE, HALF_SIZE);
/// End of every SP3 reset image in DRAM (exclusive).
pub const IMAGE_END: u64 = 0x7600_0000;
/// Real-mode segment the PSP releases x86 in: CS base = image end − 64 KiB,
/// IP = `0xfff0`. Instruction-checked only indirectly: the vendor's 16-bit
/// code addresses its GDT descriptor as `cs:0xfb50` (Rome S8030, flash
/// `0xfffffb50`), which is right only for this base (or for `0xffff_0000`
/// with the identical flash copy on top); AGESA patches the AP reset vector
/// in the DRAM copy (CCX §3.7).
pub const RESET_SEGMENT_BASE: u64 = IMAGE_END - 0x1_0000;

/// Where the PSP puts the reset image (BIOS directory entry `0x62`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResetGeometry {
    /// Offset of the image in the 16 MiB half.
    pub flash_offset: u32,
    pub size: u32,
    /// DRAM destination (copy target and link address).
    pub destination: u64,
}

/// Why a reset geometry is not usable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeometryError {
    /// The DRAM copy must end at [`IMAGE_END`].
    DramEnd,
    /// The flash copy must end at the top of the half: the vendor SEC jumps
    /// into the flash copy first (FIRMWARE_IMAGE §5), and our 16-bit entry
    /// may be fetched from either copy (ROM2 shows the top of the half).
    FlashEnd,
    /// Destination and size must be 64 KiB multiples and cover the 64 KiB
    /// real-mode segment.
    Alignment,
    /// The image would overlap the early region.
    EarlyRegion,
}

impl ResetGeometry {
    pub const fn dram(&self) -> Region {
        Region::new(self.destination, self.size as u64)
    }

    /// Where the PSP releases the BSP (and the SMU the APs).
    pub const fn reset_vector(&self) -> u64 {
        self.destination + self.size as u64 - 0x10
    }

    pub const fn check(&self) -> Result<(), GeometryError> {
        if self.destination + self.size as u64 != IMAGE_END {
            Err(GeometryError::DramEnd)
        } else if self.flash_offset as u64 + self.size as u64 != HALF_SIZE {
            Err(GeometryError::FlashEnd)
        } else if !self.destination.is_multiple_of(0x1_0000)
            || !self.size.is_multiple_of(0x1_0000)
            || self.size < 0x1_0000
        {
            Err(GeometryError::Alignment)
        } else if self.destination < DEFERRED_BUFFER.end() {
            Err(GeometryError::EarlyRegion)
        } else {
            Ok(())
        }
    }
}

/// The common 3 MiB reset-image budget, including the graphical UEFI
/// payload. Every composed `0x62` entry is rewritten to this geometry.
/// The reset vector and the firmware's early-RAM reservations stay fixed;
/// the settings store and FFS limit follow the lower flash start.
pub const RESET: ResetGeometry = ResetGeometry {
    flash_offset: 0xd0_0000,
    size: 0x30_0000,
    destination: 0x75d0_0000,
};

const _: () = assert!(RESET.check().is_ok());

/// Offset of the fstart FFS in its half: above the PSP partition of every
/// generation (`partition-end` of its firmware table).
pub const FFS_OFFSET: u32 = 0x60_0000;

/// The settings store: the EFI variable store CrabEFI writes, which also
/// holds the option overrides the boot reads (`fstart_options`). It sits
/// at the top of the FFS window of its half, below the reset image, in
/// 4 KiB sectors the SPI100 command engine erases; a new image has it
/// erased. A CPU of the other generation has the other half's.
pub const NVRAM: Region = Region::new(ROM2.base + RESET.flash_offset as u64 - 0x4_0000, 0x4_0000);

/// The FFS: `FFS_OFFSET` of the booted half up to [`NVRAM`].
pub const FFS_WINDOW: Region = Region::new(
    ROM2.base + FFS_OFFSET as u64,
    NVRAM.base - ROM2.base - FFS_OFFSET as u64,
);

pub const EARLY_REGION: Region = Region::new(0x7500_0000, 0xc0_0000);

/// Warm-reset-preserved DRAM for CrabEFI's deferred runtime variable journal:
/// 128 KiB above [`EARLY_REGION`] and below [`RESET`], inside the reserved
/// 16 MiB write-back window (`LAYOUT.early`) and untouched by early firmware
/// init or the PSP reset-image copy.
pub const DEFERRED_BUFFER: Region = Region::new(EARLY_REGION.end(), 0x2_0000);

/// The reset image in DRAM and everything it needs besides its own bytes,
/// in the vendor's 16 MiB write-back window (its MTRR 7 window, the
/// layout's cache window). 256 PDPTs of 1 GiB pages (every Zen core has
/// `PDPE1GB`) cover the whole lower canonical half (128 TiB), so DRAM of a
/// full 2P system and the DF's 64-bit MMIO windows are mapped without
/// later table growth. `.data` stays in the image (it is already in
/// DRAM); `data` is BSS; the per-AP stacks come from the heap.
/// The store holds the ACPI/SMBIOS tables and records; only its used part
/// needs to stay reserved, but the early region is reserved as a whole.
pub const LAYOUT: Layout = Layout {
    early: Region::new(EARLY_REGION.base, IMAGE_END - EARLY_REGION.base),
    page_tables: EARLY_REGION.base,
    pdpts: 256,
    data: Region::new(0x7520_0000, 0x10_0000),
    heap: Region::new(0x7560_0000, 0x40_0000),
    stack: Region::new(0x75a0_0000, 0x4_0000),
    store: Some(Region::new(0x75b0_0000, 0x10_0000)),
    image: RESET.dram(),
    flash: ROM2,
    ffs: Some(FFS_WINDOW),
}
.check();

const _: () = assert!(EARLY_REGION.contains(&LAYOUT.store.unwrap()));
const _: () =
    assert!(LAYOUT.early.contains(&DEFERRED_BUFFER) && DEFERRED_BUFFER.end() <= RESET.destination);

pub const SLOT_WORKSPACE: Region = Region::new(0x7530_0000, 0x70_0000);
pub const SLOT_HANDOFF: Region = Region::new(0x75a4_0000, 0x1000);
pub const SLOT_TRAMPOLINE: Region = Region::new(0x75a4_1000, 0x1000);

const _: () = {
    assert!(SLOT_WORKSPACE.base >= LAYOUT.data.end());
    assert!(SLOT_WORKSPACE.end() <= LAYOUT.heap.end());
    assert!(SLOT_HANDOFF.base >= LAYOUT.stack.end());
    assert!(SLOT_TRAMPOLINE.base >= SLOT_HANDOFF.end());
    assert!(SLOT_TRAMPOLINE.end() <= LAYOUT.store.unwrap().base);
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_image_and_ffs_window() {
        assert_eq!(RESET.reset_vector(), 0x75ff_fff0);
        assert!(LAYOUT.cache_window().contains(&RESET.dram()));
        assert_eq!(FFS_WINDOW.base, 0xff60_0000);
        assert_eq!(FFS_WINDOW.end(), 0xffcc_0000);
        let low = ResetGeometry {
            flash_offset: 0xb0_0000,
            size: 0x50_0000,
            destination: 0x75b0_0000,
        };
        assert_eq!(low.check(), Err(GeometryError::EarlyRegion));
        let unaligned = ResetGeometry {
            size: 0x25_8000,
            destination: 0x75da_8000,
            flash_offset: 0xda_8000,
        };
        assert_eq!(unaligned.check(), Err(GeometryError::Alignment));
    }
}
