// SPDX-License-Identifier: MIT OR Apache-2.0
//! The flash anchor: where a reset image finds its FFS in the SPI flash.
//!
//! The image builder patches it into the reset image; the reset image reads
//! it to map the FFS through ROM2 or ROM3. Both sides use this one
//! definition, so the builder needs no silicon driver.
use zerocopy::little_endian::U32;
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

/// Magic and version of [`FlashAnchor`].
pub const ANCHOR_MAGIC: [u8; 8] = *b"SP3FLASH";
pub const ANCHOR_VERSION: u32 = 2;
pub const ANCHOR_SIZE: usize = 40;

/// Where the reset image's FFS lives in the SPI flash, as absolute flash
/// offsets (read through ROM3, so it does not matter which half ROM2
/// shows). The reset image links a [`FlashAnchor::placeholder`] at an
/// 8-byte aligned address; the image builder fills it in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C, align(8))]
pub struct FlashAnchor {
    pub magic: [u8; 8],
    pub version: U32,
    /// Size of the flash part.
    pub flash_size: U32,
    /// FFS start, flash offset.
    pub ffs_offset: U32,
    pub ffs_size: U32,
    /// The slots of an RO/A or RO/A/B flash: how many (0: none), where
    /// their state starts and the size of each. They follow the two state
    /// sectors, and the FFS above is RO's.
    pub slot_count: U32,
    pub slot_state: U32,
    pub slot_size: U32,
    pub reserved: U32,
}

const _: () = assert!(core::mem::size_of::<FlashAnchor>() == ANCHOR_SIZE);

impl FlashAnchor {
    /// The unpatched site: magic and version, no FFS.
    pub const fn placeholder() -> Self {
        Self::new(0, 0, 0)
    }

    pub const fn new(flash_size: u32, ffs_offset: u32, ffs_size: u32) -> Self {
        Self {
            magic: ANCHOR_MAGIC,
            version: U32::new(ANCHOR_VERSION),
            flash_size: U32::new(flash_size),
            ffs_offset: U32::new(ffs_offset),
            ffs_size: U32::new(ffs_size),
            slot_count: U32::ZERO,
            slot_state: U32::ZERO,
            slot_size: U32::ZERO,
            reserved: U32::ZERO,
        }
    }

    #[must_use]
    pub const fn with_slots(mut self, count: u32, state: u32, size: u32) -> Self {
        self.slot_count = U32::new(count);
        self.slot_state = U32::new(state);
        self.slot_size = U32::new(size);
        self
    }

    /// A patched anchor: right magic and version, an FFS inside a flash
    /// of 16, 32 or 64 MiB.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let anchor = Self::read_from_bytes(bytes.get(..ANCHOR_SIZE)?).ok()?;
        let flash = anchor.flash_size.get();
        let end = anchor.ffs_offset.get().checked_add(anchor.ffs_size.get())?;
        let (count, state, size) = (
            u64::from(anchor.slot_count.get()),
            u64::from(anchor.slot_state.get()),
            u64::from(anchor.slot_size.get()),
        );
        // The state sectors, the slots and RO's FFS, all in one 16 MiB half,
        // which one ROM window shows, and on the part's 4 KiB sectors.
        let half = crate::HALF_SIZE as u64;
        let slots = match count {
            0 => state == 0 && size == 0,
            1 | 2 => {
                size != 0
                    && state.is_multiple_of(0x1000)
                    && size.is_multiple_of(0x1000)
                    && state + 0x2000 + count * size <= u64::from(anchor.ffs_offset.get())
                    && state / half == (u64::from(end) - 1) / half
            }
            _ => false,
        };
        (anchor.magic == ANCHOR_MAGIC
            && anchor.version.get() == ANCHOR_VERSION
            && matches!(flash, 0x100_0000 | 0x200_0000 | 0x400_0000)
            && anchor.ffs_size.get() != 0
            && slots
            && anchor.reserved.get() == 0
            && end <= flash)
            .then_some(anchor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HALF: u32 = crate::HALF_SIZE as u32;

    #[test]
    fn anchor_placeholder_and_patched_value() {
        let placeholder = FlashAnchor::placeholder();
        assert_eq!(placeholder.as_bytes().len(), ANCHOR_SIZE);
        assert_eq!(&placeholder.as_bytes()[..8], b"SP3FLASH");
        assert!(FlashAnchor::parse(placeholder.as_bytes()).is_none());
        let patched = FlashAnchor::new(2 * HALF, 0x60_0000, 0x10_0000);
        assert_eq!(FlashAnchor::parse(patched.as_bytes()), Some(patched));
        let outside = FlashAnchor::new(HALF, 0xf0_0000, 0x20_0000);
        assert!(FlashAnchor::parse(outside.as_bytes()).is_none());
        let parses = |anchor: FlashAnchor| FlashAnchor::parse(anchor.as_bytes()).is_some();
        let ro = FlashAnchor::new(2 * HALF, 0xa8_1000, 0x10_0000);
        let slots = |count, state, size| parses(ro.with_slots(count, state, size));
        assert!(slots(2, 0x60_0000, 0x23_f000));
        for (count, state, size) in [
            (0, 0x60_0000, 0),
            (2, 0x60_0000, 0),
            (3, 0x60_0000, 0x1000),
            (2, 0x60_0000, 0x24_0000),
            (2, 0x60_0000, 0xffff_f000),
            (2, 0x60_0100, 0x23_e000),
            (2, 0x60_0000, 0x23_e800),
        ] {
            assert!(!slots(count, state, size), "{count} {state:#x} {size:#x}");
        }
        // RO's FFS reaches into the upper half, which slots do not allow.
        let upper = FlashAnchor::new(2 * HALF, 0xf8_0000, 0x10_0000);
        assert!(parses(upper));
        assert!(!parses(upper.with_slots(1, 0x60_0000, 0x1000)));
        let mut reserved = ro;
        reserved.reserved.set(1);
        assert!(!parses(reserved));
    }
}
