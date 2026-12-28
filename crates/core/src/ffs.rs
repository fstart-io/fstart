//! Firmware Filesystem (FFS) types — unified region model.
//!
//! The FFS describes the layout of a firmware flash image. Every meaningful
//! byte range is modeled as a **region**. The image is a flat list of
//! top-level regions, each of which is either:
//!
//! - A **Container** holding named file entries (stages, configs, etc.)
//! - A **Raw** reserved area (NVS, scratch pads)
//!
//! ## Flash layout
//!
//! ```text
//! ┌─────────────────────────────────────────────────────────┐
//! │ Bootblock (XIP from flash)                              │
//! │  ┌────────────────────────────────────────────────────┐  │
//! │  │ Locator Block (embedded in bootblock binary)       │  │
//! │  │  • MAGIC: "FSTART01"                               │  │
//! │  │  • pointer → signed 544-byte boot root             │  │
//! │  │  • location only; constant trust is separate       │  │
//! │  └────────────────────────────────────────────────────┘  │
//! │  … bootblock code …                                     │
//! ├─────────────────────────────────────────────────────────┤
//! │ Additional RO files (stages, data, …)                   │
//! ├─────────────────────────────────────────────────────────┤
//! │ RW-A files (optional, updatable)                        │
//! ├─────────────────────────────────────────────────────────┤
//! │ RW-B files (optional, A/B safe update)                  │
//! ├─────────────────────────────────────────────────────────┤
//! │ NVS region (optional, raw 0xFF-filled)                  │
//! ├─────────────────────────────────────────────────────────┤
//! │ Directory (flat tables), then signed boot root          │
//! └─────────────────────────────────────────────────────────┘
//! ```
//!
//! ## Unified region model
//!
//! Instead of separate `Manifest`, `RwSlotPointer`, and `NvsPointer` types,
//! everything is a `Region` with a `RegionContent` enum:
//!
//! - `Container { children }` — a signed collection of file entries
//! - `Raw { fill }` — reserved space filled with a constant byte
//!
//! The ergonomic manifest is encoded into revision-2 directory tables and
//! authenticated by the root's SHA-256 reference, not a second signature.
//! Exact root and directory wire definitions live in fstart-ffs.

pub mod locator;
pub mod slots;
pub mod trust;

use heapless::String as HString;

// ============================================================================
// Magic and version
// ============================================================================

/// Location-only initial-image wire format. Version 6 combined anchors are not decoded.
pub use locator::{
    LOCATOR_MAGIC, LOCATOR_SIZE, LOCATOR_VERSION, LocatorBlock, LocatorRef, ROOT_SIZE,
};

/// Bounded key capacity of the independent constant trust policy.
pub const TRUST_MAX_KEYS: usize = 4;

/// FFS `FileType::Data` name of the standalone `FSMM` handler image.
pub const SMM_IMAGE_ASSET: &str = "smm.bin";

/// A public key embedded in constant policy for root verification.
///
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
    /// Key identifier (matches `key_id` in `Signature` for key selection).
    pub key_id: u8,
    /// Algorithm this key is for: [`Self::ALG_ECDSA_P384`]. Any other value,
    /// including the zero of an unused slot, names no key.
    pub algorithm: u8,
    /// Padding for alignment.
    pub _pad: [u8; 2],
    /// The public point, big-endian affine `x || y` (SEC1 uncompressed
    /// without its `0x04` tag).
    pub key: [u8; 96],
}

impl VerificationKey {
    /// Algorithm byte for ECDSA P-384 with SHA-384. Values 0 and 1 were
    /// Ed25519 and ECDSA P-256 and stay unassigned.
    pub const ALG_ECDSA_P384: u8 = 2;

    /// A zeroed key (used to fill unused slots in constant policy).
    pub const ZERO: Self = Self {
        key_id: 0,
        algorithm: 0,
        _pad: [0; 2],
        key: [0; 96],
    };

    /// An ECDSA P-384 key from its affine point `x || y`.
    pub const fn ecdsa_p384(key_id: u8, point: [u8; 96]) -> Self {
        Self {
            key_id,
            algorithm: Self::ALG_ECDSA_P384,
            _pad: [0; 2],
            key: point,
        }
    }

    /// The algorithm, or `None` for an unassigned algorithm byte.
    pub fn signature_kind(&self) -> Option<SignatureKind> {
        match self.algorithm {
            Self::ALG_ECDSA_P384 => Some(SignatureKind::EcdsaP384),
            _ => None,
        }
    }
}

// ============================================================================
// Image manifest — the top-level region table
// ============================================================================

/// The image manifest — top-level table of all regions in the firmware image.
///
/// Used by host tools, the WASM assembler, and tests; firmware reads the
/// zero-copy directory view instead.
#[cfg(feature = "alloc")]
#[derive(Debug, Clone)]
pub struct ImageManifest {
    /// All top-level regions in the image.
    ///
    /// Typically: one Container "ro", optionally Container "rw-a"/"rw-b",
    /// optionally Raw "nvs". Descriptor-based x86 images may also list
    /// descriptor/GbE/ME raw regions that are outside the BIOS image.
    pub regions: alloc::vec::Vec<Region>,
}

/// Five descriptor regions (FD, ME, GbE, PDR, BIOS) plus the BIOS-region
/// split into the memory-training cache and the RO container.
pub const MAX_IMAGE_REGIONS: usize = 8;

// ============================================================================
// Regions — the unified abstraction
// ============================================================================

/// A top-level region in the firmware image.
///
/// Every meaningful byte range is a Region. The `content` enum discriminates
/// what the region contains.
#[cfg(feature = "alloc")]
#[derive(Debug, Clone)]
pub struct Region {
    /// Region name (e.g., `"ro"`, `"rw-a"`, `"rw-b"`, `"nvs"`).
    pub name: HString<64>,
    /// Offset from image base (bytes).
    pub offset: u32,
    /// Total size of this region in bytes.
    pub size: u32,
    /// What this region contains.
    pub content: RegionContent,
}

/// What a top-level region contains.
#[cfg(feature = "alloc")]
#[derive(Debug, Clone)]
pub enum RegionContent {
    /// A container holding file entries (stages, configs, data blobs).
    ///
    /// This is the unit of cryptographic signing — each container's
    /// file entries are covered by the image manifest's signature.
    Container {
        /// File entries and other children within this container.
        children: alloc::vec::Vec<RegionEntry>,
    },

    /// Raw reserved space with no internal structure.
    ///
    /// Used for NVS (non-volatile storage), scratch pads, etc.
    /// Pre-filled with `fill` byte (typically 0xFF for erased flash).
    Raw {
        /// Fill byte (0xFF for erased flash convention).
        fill: u8,
    },
}

/// A child entry within a Container region.
///
/// Each entry is a named, typed byte range within its parent region.
/// Offsets are relative to the parent `Region`'s offset.
#[cfg(feature = "alloc")]
#[derive(Debug, Clone)]
pub struct RegionEntry {
    /// Entry name (e.g., `"bootblock"`, `"main"`, `"board.cfg"`).
    pub name: HString<64>,
    /// Offset from the parent region's base (bytes).
    pub offset: u32,
    /// Total size of this entry in bytes.
    pub size: u32,
    /// What this entry contains.
    pub content: EntryContent,
}

/// What a child entry within a container contains.
#[cfg(feature = "alloc")]
#[derive(Debug, Clone)]
pub enum EntryContent {
    /// A loadable file composed of segments (stages, payloads, configs).
    ///
    /// Each file may have multiple segments (e.g., `.text` + `.data` + `.bss`).
    /// Digests cover the concatenated uncompressed segment data.
    File {
        /// Type of file — influences how the loader treats it.
        file_type: FileType,
        /// Segments that make up this file (text, rodata, data, bss,
        /// page tables/IDT, plus additional x86 boot/reset sections).
        segments: alloc::vec::Vec<Segment>,
        /// Integrity digests over concatenated uncompressed segment data.
        digests: DigestSet,
    },

    /// Raw reserved space within a container.
    Raw {
        /// Fill byte.
        fill: u8,
    },
}

// ============================================================================
// File types
// ============================================================================

/// Type of file in the FFS.
///
/// File type influences how the loader treats the file (e.g., code files
/// may need I-cache invalidation after loading).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileType {
    /// Executable stage binary — loaded and jumped to.
    StageCode,
    /// Board configuration blob.
    BoardConfig,
    /// OS kernel or other payload.
    Payload,
    /// Flattened Device Tree blob.
    Fdt,
    /// Generic data blob (read-only).
    Data,
    /// Raw region — a plain area with no special semantics.
    Raw,
    /// Runtime firmware blob (SBI firmware or ATF BL31).
    Firmware,
    /// FIT (Flattened Image Tree) image for runtime parsing.
    FitImage,
    /// CPU microcode update blob. The CPU vendor authenticates update records;
    /// fstart still records normal file digests when the entry is signed.
    CpuMicrocode,
    /// Initial RAM filesystem (initramfs / initrd) — loaded to RAM and
    /// passed to the kernel via FDT `/chosen/linux,initrd-start` and
    /// `linux,initrd-end` properties.
    Initramfs,
}

// ============================================================================
// Segments — sub-file load units
// ============================================================================

/// A segment within a file — one contiguous load unit.
///
/// Binary files (stages, payloads) are composed of segments analogous to
/// ELF program headers. Each segment has a content kind (code or data),
/// a load address, independent compression, and permission flags for
/// future paging / MPU support.
///
/// ## In-place decompression
///
/// Compressed segments support in-place decompression following coreboot's
/// technique: the compressed data is loaded to the **end** of the output
/// buffer (`load_addr + in_place_size - stored_size`), then decompressed
/// from head to tail. The decompressor reads from the tail while writing
/// from the head, so the write pointer never overtakes the read pointer as
/// long as the buffer is large enough.
///
/// The builder verifies in-place safety empirically by simulating the
/// decompression at build time. `in_place_size` records the minimum buffer
/// size required (always `>= loaded_size`). For uncompressed segments
/// `in_place_size == 0` (unused).
#[derive(Debug, Clone)]
pub struct Segment {
    /// Segment name (e.g., `".text"`, `".data"`, `".rodata"`, `".bss"`).
    pub name: HString<32>,
    /// What kind of content this segment contains.
    pub kind: SegmentKind,
    /// Offset of the segment's (possibly compressed) data from the start
    /// of the **parent region entry** (not from image base).
    pub offset: u32,
    /// Size of segment data as stored in flash (after compression).
    pub stored_size: u32,
    /// Exact initialized bytes after decompression; excludes a BSS tail.
    pub initialized_size: u32,
    /// SHA-256 of exact stored bytes (zero for pure zero-fill).
    pub stored_digest: [u8; 32],
    /// SHA-256 of exact initialized bytes (zero for pure zero-fill).
    pub loaded_digest: [u8; 32],
    /// Size of segment data after decompression (original size).
    /// For BSS segments this is the zero-fill size; `stored_size` is 0.
    pub loaded_size: u32,
    /// Disjoint workspace bytes: initialized output plus stored compressed input.
    /// The historical field name is retained in the ergonomic schema only;
    /// overlapping shared/mutable Rust slices are never permitted.
    /// `0` for uncompressed or BSS segments.
    pub in_place_size: u32,
    /// Load address — where this segment should be placed in memory.
    pub load_addr: u64,
    /// Compression algorithm used on this segment's data.
    pub compression: Compression,
    /// Memory permission flags — hints for paging / MPU setup.
    pub flags: SegmentFlags,
}

/// Segment content kind — influences cache management and paging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentKind {
    /// Executable code — may need I-cache invalidation after loading.
    Code,
    /// Initialized read-only data.
    ReadOnlyData,
    /// Initialized read-write data.
    ReadWriteData,
    /// Uninitialized data (`.bss`) — zero-filled, not stored in flash.
    /// `stored_size` should be 0 for BSS segments.
    Bss,
}

/// Memory permission flags for a segment (hints for paging / MPU).
///
/// These are used by stages that set up page tables or MPU regions.
/// Firmware running without memory protection can ignore them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentFlags {
    /// Segment contains executable code.
    pub execute: bool,
    /// Segment is writable.
    pub write: bool,
    /// Segment is readable (always true in practice).
    pub read: bool,
}

impl SegmentFlags {
    /// Code segment: read + execute, no write.
    pub const CODE: Self = Self {
        execute: true,
        write: false,
        read: true,
    };

    /// Read-only data: read only, no write, no execute.
    pub const RODATA: Self = Self {
        execute: false,
        write: false,
        read: true,
    };

    /// Read-write data: read + write, no execute.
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

/// Compression algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "host", derive(serde::Serialize, serde::Deserialize))]
pub enum Compression {
    /// No compression.
    None,
    /// LZ4 block compression (fast decompression, moderate ratio).
    Lz4,
    /// LZMA-Alone stream with a bounded decoder dictionary.
    Lzma,
    /// misa77 stream (almost as small as LZMA, faster to decompress).
    Misa77,
}

impl Compression {
    pub const fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Lz4 => "LZ4",
            Self::Lzma => "LZMA",
            Self::Misa77 => "misa77",
        }
    }
}

// ============================================================================
// Digests
// ============================================================================

/// Set of digests for integrity verification (algorithm agility).
///
/// Both digests may be present simultaneously for dual-digest verification.
/// At least one must be present for any file in a verified manifest.
#[derive(Debug, Clone, Default)]
pub struct DigestSet {
    /// SHA-256 digest (32 bytes).
    pub sha256: Option<[u8; 32]>,
    /// SHA3-256 digest (32 bytes).
    pub sha3_256: Option<[u8; 32]>,
}

// ============================================================================
// Signatures
// ============================================================================

/// Which signature algorithm is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureKind {
    /// ECDSA over P-384 / secp384r1 with SHA-384.
    EcdsaP384,
}

/// Bytes of a signature on the wire.
pub const SIGNATURE_SIZE: usize = 96;

/// Cryptographic signature over a manifest (algorithm-agile).
#[derive(Debug, Clone)]
pub struct Signature {
    /// Which key was used to produce this signature (matches constant-policy key_id).
    pub key_id: u8,
    /// Algorithm used.
    pub kind: SignatureKind,
    /// ECDSA P-384: big-endian `r || s` (IEEE P1363).
    pub bytes: [u8; SIGNATURE_SIZE],
}

impl Signature {
    /// An ECDSA P-384 signature from big-endian `r || s`.
    pub const fn ecdsa_p384(key_id: u8, bytes: [u8; SIGNATURE_SIZE]) -> Self {
        Self {
            key_id,
            kind: SignatureKind::EcdsaP384,
            bytes,
        }
    }
}
