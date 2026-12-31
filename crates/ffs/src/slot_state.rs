// SPDX-License-Identifier: MIT OR Apache-2.0
//! The slots of RO/A and RO/A/B: where they are, and what the running firmware
//! needs to mark its own and to update another.

use fstart_core::services::{FlashRegion, ServiceError};
use zerocopy::byteorder::U32;

pub const SECTOR_SIZE: usize = 4096;
/// All the marks of a slot (`crate::mark`).
pub const MARKS_SIZE: usize = 256;
/// From the start of the slot: the end of its first sector.
pub const MARKS_OFFSET: usize = SECTOR_SIZE - MARKS_SIZE;
pub const ERASED_BYTE: u8 = 0xff;
/// How often RO starts an image that is not confirmed.
pub const DEFAULT_TRIAL_ATTEMPTS: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Slot {
    A = 0,
    B = 1,
    Recovery = 0xff,
}

impl Slot {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::A),
            1 => Some(Self::B),
            0xff => Some(Self::Recovery),
            _ => None,
        }
    }

    /// Name for logs: `A`, `B` or `Recovery`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
            Self::Recovery => "Recovery",
        }
    }

    pub const fn other_rw(self) -> Option<Self> {
        match self {
            Self::A => Some(Self::B),
            Self::B => Some(Self::A),
            Self::Recovery => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutError {
    Unaligned,
    EmptySlot,
    OutOfBounds,
    OverlappingRegions,
    MismatchedSlotSizes,
}

/// RO-owned flash geometry for slot selection and updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotExtent {
    pub offset: u32,
    pub size: u32,
}

impl SlotExtent {
    pub const fn end(self) -> Option<u32> {
        self.offset.checked_add(self.size)
    }

    pub fn validate(self, capacity: u32) -> Result<(), LayoutError> {
        let sector = SECTOR_SIZE as u32;
        if self.size == 0 {
            return Err(LayoutError::EmptySlot);
        }
        if !self.offset.is_multiple_of(sector) || !self.size.is_multiple_of(sector) {
            return Err(LayoutError::Unaligned);
        }
        let end = self.end().ok_or(LayoutError::OutOfBounds)?;
        if end > capacity {
            return Err(LayoutError::OutOfBounds);
        }
        Ok(())
    }

    pub const fn overlaps(self, other: Self) -> bool {
        let (Some(a_end), Some(b_end)) = (self.end(), other.end()) else {
            return true;
        };
        self.offset < b_end && other.offset < a_end
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotLayout {
    /// Single RW slot (`RW_A`) with RO recovery fallback.
    RoA {
        state_sector_0: u32,
        state_sector_1: u32,
        slot_a: SlotExtent,
    },
    /// Dual RW slots (`RW_A` and `RW_B`) with automatic fallback and RO recovery.
    RoAB {
        state_sector_0: u32,
        state_sector_1: u32,
        slot_a: SlotExtent,
        slot_b: SlotExtent,
    },
}

impl SlotLayout {
    pub const fn state_sectors(&self) -> (u32, u32) {
        match *self {
            Self::RoA {
                state_sector_0,
                state_sector_1,
                ..
            }
            | Self::RoAB {
                state_sector_0,
                state_sector_1,
                ..
            } => (state_sector_0, state_sector_1),
        }
    }

    pub const fn extent(&self, slot: Slot) -> Option<SlotExtent> {
        match (*self, slot) {
            (Self::RoA { slot_a, .. } | Self::RoAB { slot_a, .. }, Slot::A) => Some(slot_a),
            (Self::RoAB { slot_b, .. }, Slot::B) => Some(slot_b),
            _ => None,
        }
    }

    pub const fn is_ab(&self) -> bool {
        matches!(self, Self::RoAB { .. })
    }

    /// Validate alignment, non-zero sizes, flash bounds, A/B size equality,
    /// and pairwise non-overlap across both state sectors and all RW slots.
    pub fn validate(&self, flash_capacity: u32) -> Result<(), LayoutError> {
        let (s0, s1) = self.state_sectors();
        let e0 = SlotExtent {
            offset: s0,
            size: SECTOR_SIZE as u32,
        };
        let e1 = SlotExtent {
            offset: s1,
            size: SECTOR_SIZE as u32,
        };
        e0.validate(flash_capacity)?;
        e1.validate(flash_capacity)?;

        match *self {
            Self::RoA { slot_a, .. } => {
                slot_a.validate(flash_capacity)?;
                let regions = [e0, e1, slot_a];
                for i in 0..regions.len() {
                    for j in (i + 1)..regions.len() {
                        if regions[i].overlaps(regions[j]) {
                            return Err(LayoutError::OverlappingRegions);
                        }
                    }
                }
            }
            Self::RoAB { slot_a, slot_b, .. } => {
                slot_a.validate(flash_capacity)?;
                slot_b.validate(flash_capacity)?;
                if slot_a.size != slot_b.size {
                    return Err(LayoutError::MismatchedSlotSizes);
                }
                let regions = [e0, e1, slot_a, slot_b];
                for i in 0..regions.len() {
                    for j in (i + 1)..regions.len() {
                        if regions[i].overlaps(regions[j]) {
                            return Err(LayoutError::OverlappingRegions);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Encode an optional slot layout into a [`fstart_core::prolog::PrologConfig`]'s
    /// wire fields (`None` zeroes all seven slot fields for a plain image).
    pub fn encode_into_prolog(
        layout: Option<Self>,
        prolog: &mut fstart_core::prolog::PrologConfig,
    ) {
        let (slot_count, s0, s1, slot_a, slot_b) = match layout {
            None => (
                0u32,
                0u32,
                0u32,
                SlotExtent { offset: 0, size: 0 },
                SlotExtent { offset: 0, size: 0 },
            ),
            Some(Self::RoA {
                state_sector_0,
                state_sector_1,
                slot_a,
            }) => (
                1u32,
                state_sector_0,
                state_sector_1,
                slot_a,
                SlotExtent { offset: 0, size: 0 },
            ),
            Some(Self::RoAB {
                state_sector_0,
                state_sector_1,
                slot_a,
                slot_b,
            }) => (2u32, state_sector_0, state_sector_1, slot_a, slot_b),
        };
        prolog.slot_count = U32::new(slot_count);
        prolog.state_sector_0 = U32::new(s0);
        prolog.state_sector_1 = U32::new(s1);
        prolog.slot_a_offset = U32::new(slot_a.offset);
        prolog.slot_a_size = U32::new(slot_a.size);
        prolog.slot_b_offset = U32::new(slot_b.offset);
        prolog.slot_b_size = U32::new(slot_b.size);
    }

    /// Decode the RO-owned slot layout carried in a [`fstart_core::prolog::PrologConfig`],
    /// returning `None` for a plain (non-slot) image or a malformed encoding.
    #[must_use]
    pub const fn from_prolog(prolog: &fstart_core::prolog::PrologConfig) -> Option<Self> {
        let state_sector_0 = prolog.state_sector_0.get();
        let state_sector_1 = prolog.state_sector_1.get();
        let slot_a = SlotExtent {
            offset: prolog.slot_a_offset.get(),
            size: prolog.slot_a_size.get(),
        };
        let slot_b = SlotExtent {
            offset: prolog.slot_b_offset.get(),
            size: prolog.slot_b_size.get(),
        };
        match prolog.slot_count.get() {
            1 if slot_a.size != 0 && slot_b.offset == 0 && slot_b.size == 0 => Some(Self::RoA {
                state_sector_0,
                state_sector_1,
                slot_a,
            }),
            2 if slot_a.size != 0 && slot_b.size == slot_a.size => Some(Self::RoAB {
                state_sector_0,
                state_sector_1,
                slot_a,
                slot_b,
            }),
            _ => None,
        }
    }
}

/// Erase a 4 KiB sector and verify every byte reads back as `0xFF`.
pub fn erase_sector_verified(
    flash: &mut (impl FlashRegion + ?Sized),
    sector_offset: u32,
) -> Result<(), ServiceError> {
    flash.erase(sector_offset, SECTOR_SIZE as u32)?;
    let mut cell = [0u8; 128];
    for at in (0..SECTOR_SIZE).step_by(cell.len()) {
        let off = sector_offset
            .checked_add(at as u32)
            .ok_or(ServiceError::InvalidParam)?;
        flash.read(off, &mut cell)?;
        if !cell.iter().all(|&b| b == ERASED_BYTE) {
            return Err(ServiceError::HardwareError);
        }
    }
    Ok(())
}

/// What RO handed the running firmware, for marking its slot and for updating
/// another.
#[derive(Debug, Clone, Copy)]
pub struct UpdateContext {
    pub layout: SlotLayout,
    pub running_slot: Slot,
    /// The slot an update replaces, if the layout has it.
    pub target: Slot,
    pub running_fw_version: u32,
    pub running_sec_version: u64,
    pub running_root_digest: [u8; 32],
    pub effective_floor: u64,
    pub trial_active: bool,
}

impl UpdateContext {
    /// Mark the running slot as one that has booted well ([`crate::mark`]).
    /// RO has no mark.
    #[cfg(feature = "sha2-digest")]
    pub fn mark(&self, flash: &mut (impl FlashRegion + ?Sized)) -> Result<(), ServiceError> {
        let Some(running) = self.layout.extent(self.running_slot) else {
            return Ok(());
        };
        let peer = self.running_slot.other_rw();
        let peer = peer.and_then(|slot| self.layout.extent(slot));
        crate::mark::confirm(flash, running, &self.running_root_digest, peer)
    }
}

/// CRC32C (Castagnoli, reflected polynomial `0x82F6_3B78`).
pub fn crc32c(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0x82f6_3b78 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerocopy::byteorder::U64;

    #[test]
    fn crc32c_standard_check_value() {
        assert_eq!(crc32c(b"123456789"), 0xe306_9283);
    }

    #[test]
    fn layout_validation_rejects_overlap_unaligned_and_mismatched_sizes() {
        let good = SlotLayout::RoAB {
            state_sector_0: 0x0000,
            state_sector_1: 0x1000,
            slot_a: SlotExtent {
                offset: 0x2000,
                size: 0x4000,
            },
            slot_b: SlotExtent {
                offset: 0x6000,
                size: 0x4000,
            },
        };
        assert_eq!(good.validate(0xa000), Ok(()));
        assert_eq!(good.validate(0x9000), Err(LayoutError::OutOfBounds));

        let same_state = SlotLayout::RoA {
            state_sector_0: 0x0000,
            state_sector_1: 0x0000,
            slot_a: SlotExtent {
                offset: 0x2000,
                size: 0x4000,
            },
        };
        assert_eq!(
            same_state.validate(0xa000),
            Err(LayoutError::OverlappingRegions)
        );

        let mismatch = SlotLayout::RoAB {
            state_sector_0: 0x0000,
            state_sector_1: 0x1000,
            slot_a: SlotExtent {
                offset: 0x2000,
                size: 0x4000,
            },
            slot_b: SlotExtent {
                offset: 0x6000,
                size: 0x5000,
            },
        };
        assert_eq!(
            mismatch.validate(0x10000),
            Err(LayoutError::MismatchedSlotSizes)
        );

        let unaligned = SlotLayout::RoA {
            state_sector_0: 0x0000,
            state_sector_1: 0x1000,
            slot_a: SlotExtent {
                offset: 0x2000,
                size: 0x1800,
            },
        };
        assert_eq!(unaligned.validate(0x10000), Err(LayoutError::Unaligned));
    }

    #[test]
    fn prolog_slot_layout_round_trips_plain_ro_a_and_ro_ab() {
        use fstart_core::prolog::{PROLOG_CONFIG_MAGIC, PROLOG_CONFIG_VERSION, PrologConfig};
        let mut prolog = PrologConfig {
            magic: PROLOG_CONFIG_MAGIC,
            version: U32::new(PROLOG_CONFIG_VERSION),
            reserved: U32::new(0),
            region_base: U64::new(0xffd0_0000),
            region_size: U64::new(0x002f_8000),
            body_offset: U64::new(0x1000),
            body_size: U64::new(0x2_0000),
            body_entry: U64::new(0x0100_0000),
            tables_base: U64::new(0x00fe_0000),
            flash_base: U64::new(0xff80_0000),
            flash_size: U64::new(0x0080_0000),
            slot_count: U32::new(0),
            state_sector_0: U32::new(0),
            state_sector_1: U32::new(0),
            slot_a_offset: U32::new(0),
            slot_a_size: U32::new(0),
            slot_b_offset: U32::new(0),
            slot_b_size: U32::new(0),
            prolog_ram_size: U32::new(0x1_0000),
        };
        let ro_a = SlotLayout::RoA {
            state_sector_0: 0,
            state_sector_1: 0x1000,
            slot_a: SlotExtent {
                offset: 0x2000,
                size: 0x20_0000,
            },
        };
        let ro_ab = SlotLayout::RoAB {
            state_sector_0: 0,
            state_sector_1: 0x1000,
            slot_a: SlotExtent {
                offset: 0x2000,
                size: 0x20_0000,
            },
            slot_b: SlotExtent {
                offset: 0x20_2000,
                size: 0x20_0000,
            },
        };
        for expected in [None, Some(ro_a), Some(ro_ab)] {
            SlotLayout::encode_into_prolog(expected, &mut prolog);
            assert!(prolog.is_valid());
            assert_eq!(SlotLayout::from_prolog(&prolog), expected);
        }
    }
}
