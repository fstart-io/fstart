// SPDX-License-Identifier: MIT OR Apache-2.0
//! Placement record in the last sector of a separate reset bank. All slot
//! offsets are relative to flash byte zero, never supplied by a writable FFS.
use crate::slot_state::{SECTOR_SIZE, SlotExtent, SlotLayout, crc32c};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned, little_endian::U32};

#[derive(FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
pub struct BankMap {
    magic: [u8; 8],
    start: U32,
    size: U32,
    count: U32,
    checksum: U32,
}

impl BankMap {
    const MAGIC: [u8; 8] = *b"FSBANK01";

    #[cfg(feature = "std")]
    pub fn new(layout: SlotLayout) -> Self {
        let mut map = Self {
            magic: Self::MAGIC,
            start: layout.start().into(),
            size: layout
                .extent(crate::slot_state::Slot::A)
                .unwrap()
                .size
                .into(),
            count: if layout.is_ab() { 2u32 } else { 1u32 }.into(),
            checksum: U32::new(0),
        };
        map.checksum = map.digest().into();
        map
    }

    fn digest(&self) -> u32 {
        crc32c(&self.as_bytes()[..core::mem::offset_of!(Self, checksum)])
    }

    /// Only erased storage denotes a plain image. Derive RO from the end
    /// of the linked bank and check all copies against that independent bound.
    pub fn decode(
        &self,
        bank: core::ops::Range<u32>,
    ) -> Result<Option<(u32, SlotLayout)>, &'static str> {
        if self.as_bytes().iter().all(|&b| b == 0xff) {
            return Ok(None);
        }
        if self.magic != Self::MAGIC
            || self.checksum.get() != self.digest()
            || self.start.get() != bank.start
        {
            return Err("invalid reset bank record");
        }
        let size = self.size.get();
        let ro = bank.end.checked_sub(size).ok_or("RO outside bank")?;
        let slot_a = SlotExtent {
            offset: bank.start,
            size,
        };
        let layout = match self.count.get() {
            1 => SlotLayout::RoA { slot_a },
            2 => SlotLayout::RoAB {
                slot_a,
                slot_b: SlotExtent {
                    offset: slot_a.end().ok_or("slot B offset")?,
                    size,
                },
            },
            _ => return Err("invalid bank slot count"),
        };
        if !ro.is_multiple_of(SECTOR_SIZE as u32) || layout.validate(ro).is_err() {
            return Err("slots outside bank");
        }
        Ok(Some((ro, layout)))
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn an_erased_record_alone_selects_plain() {
        let bank = 0x4000..0x10000;
        let bytes = [0xff; size_of::<BankMap>()];
        let erased = BankMap::ref_from_bytes(&bytes).unwrap();
        assert_eq!(erased.decode(bank.clone()), Ok(None));
        let slot_a = SlotExtent {
            offset: bank.start,
            size: 0x4000,
        };
        let slot_b = SlotExtent {
            offset: 0x8000,
            ..slot_a
        };
        for layout in [
            SlotLayout::RoA { slot_a },
            SlotLayout::RoAB { slot_a, slot_b },
        ] {
            let map = BankMap::new(layout);
            assert_eq!(map.decode(bank.clone()), Ok(Some((0xc000, layout))));
            // A valid record still cannot move the linked bank or overlap RO.
            assert!(map.decode(0x5000..0x10000).is_err());
            assert!(map.decode(0x4000..0xb000).is_err());
            for i in 0..size_of::<BankMap>() {
                let mut damaged = map.as_bytes().to_vec();
                damaged[i] ^= 1;
                assert!(
                    BankMap::ref_from_bytes(&damaged)
                        .unwrap()
                        .decode(bank.clone())
                        .is_err()
                );
            }
        }
    }
}
