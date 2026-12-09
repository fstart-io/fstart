//! Initial-image location metadata. This is bounded transport, never key or
//! signature policy. Only uncompressed initial images may contain a patch site.

use zerocopy::byteorder::{LE, U32};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

pub const LOCATOR_MAGIC: [u8; 8] = *b"FSTART01";
pub const LOCATOR_VERSION: u32 = 7;
pub const LOCATOR_SIZE: usize = 40;
/// Bytes of the signed boot root a locator points at.
pub const ROOT_SIZE: usize = 544;

/// Existing x86 pre-Rust offsets through `microcode_size` are retained. The last
/// word locates the packed filesystem within a platform-owned media window.
#[derive(Debug, Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C, align(8))]
pub struct LocatorBlock {
    pub magic: [u8; 8],
    pub version: U32<LE>,
    pub root_offset: U32<LE>,
    pub root_size: U32<LE>,
    pub total_image_size: U32<LE>,
    pub anchor_offset: U32<LE>,
    pub microcode_offset: U32<LE>,
    pub microcode_size: U32<LE>,
    pub image_offset: U32<LE>,
}

const _: () = {
    assert!(core::mem::size_of::<LocatorBlock>() == LOCATOR_SIZE);
    // Initial-image placeholders are scanned at eight-byte boundaries.
    assert!(core::mem::align_of::<LocatorBlock>() == 8);
    assert!(core::mem::offset_of!(LocatorBlock, anchor_offset) == 24);
    assert!(core::mem::offset_of!(LocatorBlock, microcode_offset) == 28);
    assert!(core::mem::offset_of!(LocatorBlock, microcode_size) == 32);
};

/// Media-relative values carried through a protected predecessor handoff.
/// Expected keys/family/minimum version deliberately cannot be transported here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaLocator {
    pub image_offset: u64,
    pub image_size: u64,
    pub root_offset: u64,
    pub root_size: u64,
    pub microcode_offset: u64,
    pub microcode_size: u64,
}

impl MediaLocator {
    /// Validate before a media read against the independently supplied platform
    /// window/device capacity. A carried image size never enlarges that window.
    pub fn validate(self, media_capacity: u64) -> bool {
        let within = |offset: u64, size: u64, limit: u64| {
            offset.checked_add(size).is_some_and(|end| end <= limit)
        };
        self.image_size != 0
            && within(self.image_offset, self.image_size, media_capacity)
            && self.root_size == ROOT_SIZE as u64
            && within(self.root_offset, self.root_size, self.image_size)
            && if self.microcode_size == 0 {
                self.microcode_offset == 0
            } else {
                self.microcode_offset != 0
                    && within(self.microcode_offset, self.microcode_size, self.image_size)
            }
    }
}

impl LocatorBlock {
    pub const fn placeholder() -> Self {
        Self {
            magic: LOCATOR_MAGIC,
            version: U32::new(LOCATOR_VERSION),
            root_offset: U32::new(0),
            root_size: U32::new(0),
            total_image_size: U32::new(0),
            anchor_offset: U32::new(0),
            microcode_offset: U32::new(0),
            microcode_size: U32::new(0),
            image_offset: U32::new(0),
        }
    }

    pub fn write_to(self, output: &mut [u8]) {
        assert!(output.len() >= LOCATOR_SIZE, "short locator output");
        output[..LOCATOR_SIZE].copy_from_slice(self.as_bytes());
    }

    /// Decode exactly one fixed-size locator, including from an unaligned
    /// handoff buffer. Version 6 combined trust/location anchors are not accepted.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let block = Self::read_from_bytes(bytes).ok()?;
        (block.magic == LOCATOR_MAGIC && block.version.get() == LOCATOR_VERSION).then_some(block)
    }

    pub fn media(self) -> MediaLocator {
        MediaLocator {
            image_offset: self.image_offset.get().into(),
            image_size: self.total_image_size.get().into(),
            root_offset: self.root_offset.get().into(),
            root_size: self.root_size.get().into(),
            microcode_offset: self.microcode_offset.get().into(),
            microcode_size: self.microcode_size.get().into(),
        }
    }
}

/// Volatile snapshot of a build-patched locator. Copying forty bytes avoids
/// borrowing mutable media while later code validates and uses its bounds.
#[derive(Clone, Copy)]
pub struct LocatorRef<'a> {
    value: LocatorBlock,
    lifetime: core::marker::PhantomData<&'a [u8]>,
}

impl<'a> LocatorRef<'a> {
    /// # Safety
    /// The forty bytes must stay readable while this snapshot is taken.
    pub unsafe fn read_volatile(data: &'a [u8]) -> Option<Self> {
        if data.len() != LOCATOR_SIZE {
            return None;
        }
        let mut bytes = [0; LOCATOR_SIZE];
        for (index, byte) in bytes.iter_mut().enumerate() {
            // SAFETY: the checked input slice contains each byte.
            *byte = unsafe { crate::mmio::read8(data.as_ptr().add(index)) };
        }
        Some(Self {
            value: LocatorBlock::parse(&bytes)?,
            lifetime: core::marker::PhantomData,
        })
    }
    pub fn root_offset(self) -> u32 {
        self.value.root_offset.get()
    }
    pub fn root_size(self) -> u32 {
        self.value.root_size.get()
    }
    pub fn total_image_size(self) -> u32 {
        self.value.total_image_size.get()
    }
    pub fn microcode_offset(self) -> u32 {
        self.value.microcode_offset.get()
    }
    pub fn microcode_size(self) -> u32 {
        self.value.microcode_size.get()
    }
    pub fn image_offset(self) -> u32 {
        self.value.image_offset.get()
    }
    pub fn media(self) -> MediaLocator {
        self.value.media()
    }
    pub fn value(self) -> LocatorBlock {
        self.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_locator_is_bounded_by_platform_capacity() {
        let valid = MediaLocator {
            image_offset: 0x21000,
            image_size: 0x80000,
            root_offset: 0x7fde0,
            root_size: ROOT_SIZE as u64,
            microcode_offset: 0,
            microcode_size: 0,
        };
        assert!(valid.validate(0x100000));
        assert!(!valid.validate(0xa0fff));
        for bad in [
            MediaLocator {
                image_offset: u64::MAX,
                ..valid
            },
            MediaLocator {
                root_offset: u64::MAX,
                ..valid
            },
            MediaLocator {
                microcode_offset: u64::MAX,
                microcode_size: 1,
                ..valid
            },
            MediaLocator {
                root_size: 0,
                ..valid
            },
            MediaLocator {
                image_size: 0,
                ..valid
            },
        ] {
            assert!(!bad.validate(u64::MAX));
        }
    }

    #[test]
    fn locator_wire_keeps_x86_offsets_and_rejects_wrong_version_or_length() {
        let locator = LocatorBlock {
            anchor_offset: U32::new(0x11223344),
            microcode_offset: U32::new(0x55667788),
            microcode_size: U32::new(0x99aabbcc),
            ..LocatorBlock::placeholder()
        };
        let mut bytes = [0; LOCATOR_SIZE];
        locator.write_to(&mut bytes);
        assert_eq!(
            &bytes[24..36],
            &[
                0x44, 0x33, 0x22, 0x11, 0x88, 0x77, 0x66, 0x55, 0xcc, 0xbb, 0xaa, 0x99
            ]
        );
        assert_eq!(
            LocatorBlock::parse(&bytes).unwrap().microcode_size.get(),
            0x99aabbcc
        );
        assert!(LocatorBlock::parse(&bytes[..39]).is_none());
        bytes[8] = 6;
        assert!(LocatorBlock::parse(&bytes).is_none());
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    fn within(offset: u64, size: u64, limit: u64) -> bool {
        u128::from(offset) + u128::from(size) <= u128::from(limit)
    }

    #[kani::proof]
    fn verify_media_locator_validate_matches_u128_spec() {
        let m = MediaLocator {
            image_offset: kani::any(),
            image_size: kani::any(),
            root_offset: kani::any(),
            root_size: kani::any(),
            microcode_offset: kani::any(),
            microcode_size: kani::any(),
        };
        let capacity: u64 = kani::any();
        let microcode = if m.microcode_size == 0 {
            m.microcode_offset == 0
        } else {
            m.microcode_offset != 0 && within(m.microcode_offset, m.microcode_size, m.image_size)
        };
        let spec = m.image_size != 0
            && within(m.image_offset, m.image_size, capacity)
            && m.root_size == ROOT_SIZE as u64
            && within(m.root_offset, m.root_size, m.image_size)
            && microcode;
        assert_eq!(m.validate(capacity), spec);
        if spec {
            kani::cover!(m.microcode_size != 0, "locator with microcode accepted");
            // Absolute media ranges stay inside the platform window.
            let base = u128::from(m.image_offset);
            assert!(base + u128::from(m.root_offset) + ROOT_SIZE as u128 <= u128::from(capacity));
            assert!(
                base + u128::from(m.microcode_offset) + u128::from(m.microcode_size)
                    <= u128::from(capacity)
            );
        }
    }

    #[kani::proof]
    fn verify_locator_block_parse_round_trips() {
        let bytes: [u8; LOCATOR_SIZE + 1] = kani::any();
        let len: usize = kani::any_where(|&l| l <= LOCATOR_SIZE + 1);
        let parsed = LocatorBlock::parse(&bytes[..len]);
        if len != LOCATOR_SIZE {
            assert!(parsed.is_none());
            return;
        }
        let Some(block) = parsed else {
            return;
        };
        kani::cover!(block.media().validate(u64::MAX), "valid locator parsed");
        assert!(block.magic == LOCATOR_MAGIC && block.version.get() == LOCATOR_VERSION);
        let mut out = [0; LOCATOR_SIZE];
        block.write_to(&mut out);
        assert!(out == bytes[..LOCATOR_SIZE]);
        let media = block.media();
        assert_eq!(media.image_offset, u64::from(block.image_offset.get()));
        assert_eq!(media.root_size, u64::from(block.root_size.get()));
    }
}
