//! Firmware Filesystem (FFS) region and manifest types.

pub mod locator;
pub mod trust;

use heapless::String as HString;

pub use locator::{
    LOCATOR_MAGIC, LOCATOR_SIZE, LOCATOR_VERSION, LocatorBlock, LocatorRef, ROOT_SIZE,
};

pub const TRUST_MAX_KEYS: usize = 4;

pub const SMM_IMAGE_ASSET: &str = "smm.bin";

/// `#[repr(C)]` fixed layout — 100 bytes per key.
#[derive(
    Debug,
    Clone,
    Copy,
    zerocopy::FromBytes,
    zerocopy::IntoBytes,
    zerocopy::Immutable,
    zerocopy::KnownLayout,
)]
#[repr(C)]
pub struct VerificationKey {
    pub key_id: u8,
    /// [`Self::ALG_ECDSA_P384`]; any other value names no key.
    pub algorithm: u8,
    pub _pad: [u8; 2],
    /// Big-endian affine `x || y` (SEC1 uncompressed without `0x04` tag).
    pub key: [u8; 96],
}

impl VerificationKey {
    /// ECDSA P-384 with SHA-384 (values 0 and 1 stay unassigned).
    pub const ALG_ECDSA_P384: u8 = 2;

    pub const ZERO: Self = Self {
        key_id: 0,
        algorithm: 0,
        _pad: [0; 2],
        key: [0; 96],
    };

    pub const fn ecdsa_p384(key_id: u8, point: [u8; 96]) -> Self {
        Self {
            key_id,
            algorithm: Self::ALG_ECDSA_P384,
            _pad: [0; 2],
            key: point,
        }
    }

    pub fn signature_kind(&self) -> Option<SignatureKind> {
        match self.algorithm {
            Self::ALG_ECDSA_P384 => Some(SignatureKind::EcdsaP384),
            _ => None,
        }
    }
}

#[cfg(feature = "alloc")]
#[derive(Debug, Clone)]
pub struct ImageManifest {
    pub regions: alloc::vec::Vec<Region>,
}

/// Five descriptor regions (FD, ME, GbE, PDR, BIOS) plus BIOS-region splits.
pub const MAX_IMAGE_REGIONS: usize = 8;

#[cfg(feature = "alloc")]
#[derive(Debug, Clone)]
pub struct Region {
    pub name: HString<64>,
    pub offset: u32,
    pub size: u32,
    pub content: RegionContent,
}

#[cfg(feature = "alloc")]
#[derive(Debug, Clone)]
pub enum RegionContent {
    Container {
        children: alloc::vec::Vec<RegionEntry>,
    },
    Raw {
        fill: u8,
    },
}

#[cfg(feature = "alloc")]
#[derive(Debug, Clone)]
pub struct RegionEntry {
    pub name: HString<64>,
    /// Offset from the parent region's base (bytes).
    pub offset: u32,
    pub size: u32,
    pub content: EntryContent,
}

#[cfg(feature = "alloc")]
#[derive(Debug, Clone)]
pub enum EntryContent {
    File {
        file_type: FileType,
        segments: alloc::vec::Vec<Segment>,
        digests: DigestSet,
    },
    Raw {
        fill: u8,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileType {
    StageCode,
    BoardConfig,
    Payload,
    Fdt,
    Data,
    Raw,
    Firmware,
    FitImage,
    CpuMicrocode,
    Initramfs,
}

#[derive(Debug, Clone)]
pub struct Segment {
    pub name: HString<32>,
    pub kind: SegmentKind,
    /// Offset from the start of the parent region entry.
    pub offset: u32,
    pub stored_size: u32,
    /// Initialized bytes after decompression; excludes BSS tail.
    pub initialized_size: u32,
    pub stored_digest: [u8; 32],
    pub loaded_digest: [u8; 32],
    pub loaded_size: u32,
    /// Disjoint workspace bytes (initialized output + stored compressed input);
    /// `0` for uncompressed or BSS segments.
    pub in_place_size: u32,
    pub load_addr: u64,
    pub compression: Compression,
    pub flags: SegmentFlags,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentKind {
    Code,
    ReadOnlyData,
    ReadWriteData,
    Bss,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentFlags {
    pub execute: bool,
    pub write: bool,
    pub read: bool,
}

impl SegmentFlags {
    pub const CODE: Self = Self {
        execute: true,
        write: false,
        read: true,
    };

    pub const RODATA: Self = Self {
        execute: false,
        write: false,
        read: true,
    };

    pub const DATA: Self = Self {
        execute: false,
        write: true,
        read: true,
    };
}

impl Default for SegmentFlags {
    fn default() -> Self {
        Self::DATA
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "host", derive(serde::Serialize, serde::Deserialize))]
pub enum Compression {
    None,
    Lz4,
    Lzma,
    Misa77,
    /// LZMA behind the x86 operand split (`fstart_ffs::x86_split`).
    SplitLzma,
}

impl Compression {
    pub const fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Lz4 => "LZ4",
            Self::Lzma => "LZMA",
            Self::Misa77 => "misa77",
            Self::SplitLzma => "split+LZMA",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct DigestSet {
    pub sha256: Option<[u8; 32]>,
    pub sha3_256: Option<[u8; 32]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureKind {
    EcdsaP384,
}

pub const SIGNATURE_SIZE: usize = 96;

#[derive(Debug, Clone)]
pub struct Signature {
    pub key_id: u8,
    pub kind: SignatureKind,
    /// ECDSA P-384: big-endian `r || s` (IEEE P1363).
    pub bytes: [u8; SIGNATURE_SIZE],
}

impl Signature {
    pub const fn ecdsa_p384(key_id: u8, bytes: [u8; SIGNATURE_SIZE]) -> Self {
        Self {
            key_id,
            kind: SignatureKind::EcdsaP384,
            bytes,
        }
    }
}
