//! Inter-stage handoff record (`FSTH` v3).

use zerocopy::byteorder::{LE, U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

use crate::ffs::locator::LocatorBlock;

/// ASCII `"FSTH"`.
pub const HANDOFF_MAGIC: u32 = 0x4653_5448;
pub const HANDOFF_VERSION: u32 = 3;
pub const HANDOFF_MAX_SIZE: usize = 256;

#[derive(Debug, Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
pub struct StageHandoff {
    magic: U32<LE>,
    version: U32<LE>,
    /// Discovered DRAM size in bytes (0 if unknown).
    pub dram_size: U64<LE>,
    /// Location-only metadata; carries no trust policy.
    pub locator: LocatorBlock,
}

const _: () = assert!(core::mem::size_of::<StageHandoff>() <= HANDOFF_MAX_SIZE);

impl StageHandoff {
    pub fn new(dram_size: u64, locator: LocatorBlock) -> Self {
        Self {
            magic: U32::new(HANDOFF_MAGIC),
            version: U32::new(HANDOFF_VERSION),
            dram_size: U64::new(dram_size),
            locator,
        }
    }

    /// Write the record to the start of `buf`; `None` if it does not fit.
    pub fn write_to(&self, buf: &mut [u8]) -> Option<usize> {
        self.write_to_prefix(buf).ok()?;
        Some(core::mem::size_of::<Self>())
    }

    /// Read a record from the start of `buf` (any alignment). Rejects a
    /// wrong magic or version and a malformed locator. A valid record is not
    /// proof of trusted provenance.
    pub fn read_from(buf: &[u8]) -> Option<Self> {
        let (handoff, _) = Self::read_from_prefix(buf).ok()?;
        (handoff.magic.get() == HANDOFF_MAGIC
            && handoff.version.get() == HANDOFF_VERSION
            && LocatorBlock::parse(handoff.locator.as_bytes()).is_some())
        .then_some(handoff)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerocopy::IntoBytes;

    fn locator() -> LocatorBlock {
        LocatorBlock {
            total_image_size: U32::new(0x10000),
            root_offset: U32::new(0xfde0),
            root_size: U32::new(crate::ffs::locator::ROOT_SIZE as u32),
            ..LocatorBlock::placeholder()
        }
    }

    #[test]
    fn round_trip_and_rejections() {
        let mut bytes = [0; HANDOFF_MAX_SIZE];
        let sent = StageHandoff::new(0x1000_0000, locator());
        let length = sent.write_to(&mut bytes).unwrap();
        assert_eq!(length, 56);
        let received = StageHandoff::read_from(&bytes).unwrap();
        assert_eq!(received.dram_size.get(), 0x1000_0000);
        assert_eq!(received.locator.as_bytes(), sent.locator.as_bytes());
        // Unaligned buffers read too.
        let mut shifted = [0; HANDOFF_MAX_SIZE + 1];
        shifted[1..].copy_from_slice(&bytes);
        assert!(StageHandoff::read_from(&shifted[1..]).is_some());
        assert!(StageHandoff::read_from(&bytes[..length - 1]).is_none());
        for corrupt in [0, 4, 16] {
            let mut bad = bytes;
            bad[corrupt] ^= 1;
            assert!(StageHandoff::read_from(&bad).is_none(), "byte {corrupt}");
        }
        assert!(sent.write_to(&mut [0; 55]).is_none());
    }
}
