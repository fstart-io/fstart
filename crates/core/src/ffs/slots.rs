// SPDX-License-Identifier: MIT OR Apache-2.0
//! Where the slots of an RO/A or RO/A/B flash are, as image assembly tells RO.
//! The one record of it, in a prolog's configuration and in the anchor of an
//! image a PSP loads. RO is never updated, so later slots read it as it is.

use zerocopy::byteorder::{LE, U32};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

/// Sectors the state and the slots are made of.
pub const SLOT_SECTOR: u32 = 0x1000;

/// Two state sectors at `state`, then `count` slots of `size` bytes. `state` is
/// the only offset in the flash part: a slot layout counts from it, so that no
/// code has to know what lies below, as the vendor's part of the flash.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    FromBytes,
    IntoBytes,
    Immutable,
    KnownLayout,
    Unaligned,
)]
#[repr(C)]
pub struct SlotGeometry {
    /// 0: a plain flash, 1: RO/A, 2: RO/A/B.
    pub count: U32<LE>,
    pub state: U32<LE>,
    pub size: U32<LE>,
}

impl SlotGeometry {
    pub const fn new(count: u32, state: u32, size: u32) -> Self {
        Self {
            count: U32::new(count),
            state: U32::new(state),
            size: U32::new(size),
        }
    }

    /// Whether this is a plain flash, or slots that end below RO's part at
    /// `ro`, an offset in the flash part.
    #[must_use]
    pub const fn is_valid(&self, ro: u32) -> bool {
        let (count, state, size) = (self.count.get(), self.state.get(), self.size.get());
        if count == 0 {
            return state == 0 && size == 0;
        }
        let end = state as u64 + 2 * SLOT_SECTOR as u64 + count as u64 * size as u64;
        count <= 2
            && size != 0
            && state.is_multiple_of(SLOT_SECTOR)
            && size.is_multiple_of(SLOT_SECTOR)
            && end <= ro as u64
    }
}
