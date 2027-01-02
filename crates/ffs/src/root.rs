//! Boot root: 448 signed bytes and a 96-byte ECDSA P-384 signature (`r || s`).
//! Revision 2 has two descriptors. Three-stage images use revision 3, which
//! drops padding, not fields, so the locator and signature stay in place.
//!
//! Parsing proves wire invariants only. Authentication additionally checks trusted
//! family/version/key policy. Neither grants memory-write or executable authority.
pub use fstart_core::ffs::ROOT_SIZE;
use fstart_core::ffs::{Compression, SIGNATURE_SIZE, Signature, VerificationKey};
use zerocopy::byteorder::{LE, U16, U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

/// Largest FFS directory accepted by the early loader and capsule installer.
pub const MAX_DIRECTORY_SIZE: u64 = 64 * 1024;
/// The stages a root names: what RO enters, and up to two it starts.
pub const MAX_BOOTSTRAP: usize = 3;
pub const SIGNED_SIZE: usize = 448;
pub const ROOT_MAGIC: [u8; 8] = *b"FSTARTBR";
pub const ROOT_VERSION: u16 = 2;
const THREE_STAGES: u16 = 3;
const COMPACT_HEADER: usize = 48;
const COMPACT_DESCRIPTOR: usize = 116;
const DIRECTORY_AT: usize = COMPACT_HEADER + MAX_BOOTSTRAP * COMPACT_DESCRIPTOR;
const _: () = assert!(DIRECTORY_AT + 52 == SIGNED_SIZE);
const _: () = assert!(ROOT_SIZE == SIGNED_SIZE + SIGNATURE_SIZE);
pub const DIRECTORY_REVISION: u32 = 2;

#[derive(Clone, Copy, FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned)]
#[repr(C)]
struct BootstrapWire {
    role: U16<LE>,
    compression: u8,
    reserved_3: [u8; 5],
    offset: U64<LE>,
    stored_size: U64<LE>,
    loaded_size: U64<LE>,
    load_addr: U64<LE>,
    entry_offset: U64<LE>,
    scratch_size: U64<LE>,
    stored_digest: [u8; 32],
    loaded_digest: [u8; 32],
    reserved_120: [u8; 40],
}
#[derive(Clone, Copy, FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned)]
#[repr(C)]
struct CompactBootstrapWire {
    role: U16<LE>,
    compression: u8,
    reserved: u8,
    offset: U64<LE>,
    stored_size: U64<LE>,
    loaded_size: U64<LE>,
    load_addr: U64<LE>,
    entry_offset: U64<LE>,
    scratch_size: U64<LE>,
    stored_digest: [u8; 32],
    loaded_digest: [u8; 32],
}
#[derive(Clone, Copy, FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned)]
#[repr(C)]
struct DirectoryWire {
    offset: U64<LE>,
    size: U64<LE>,
    digest: [u8; 32],
    revision: U32<LE>,
    reserved: [u8; 12],
}
#[derive(Clone, Copy, FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned)]
#[repr(C)]
struct CompactDirectoryWire {
    offset: U64<LE>,
    size: U64<LE>,
    digest: [u8; 32],
    revision: U32<LE>,
}
#[derive(Clone, Copy, FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned)]
#[repr(C)]
struct RootWire {
    magic: [u8; 8],
    version: U16<LE>,
    header_len: U16<LE>,
    root_size: U32<LE>,
    security_version: U64<LE>,
    image_family: [u8; 16],
    key_id: U32<LE>,
    fw_version: U32<LE>,
    reserved: [u8; 16],
}
const _: () = assert!(core::mem::size_of::<BootstrapWire>() == 160);
const _: () = assert!(core::mem::size_of::<CompactBootstrapWire>() == COMPACT_DESCRIPTOR);
const _: () = assert!(core::mem::size_of::<DirectoryWire>() == 64);
const _: () = assert!(core::mem::size_of::<CompactDirectoryWire>() == 52);
const _: () = assert!(core::mem::size_of::<RootWire>() == 64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootError {
    InvalidFormat,
    UnsupportedVersion,
    OutOfBounds,
    PolicyRejected,
    SignatureInvalid,
    UnsupportedAlgorithm,
    DigestMismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum BootstrapRole {
    Postcar = 1,
    Mainstage = 2,
    /// The stage at the reset vector, if later ones follow it: a slot's copy
    /// of it is what RO enters.
    First = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootstrapDescriptor {
    pub role: BootstrapRole,
    pub compression: Compression,
    pub offset: u64,
    pub stored_size: u64,
    /// Initialized bytes only; BSS belongs to authenticated startup.
    pub loaded_size: u64,
    pub load_addr: u64,
    pub entry_offset: u64,
    pub scratch_size: u64,
    pub stored_digest: [u8; 32],
    pub loaded_digest: [u8; 32],
}

impl BootstrapDescriptor {
    pub fn validate(&self, image_size: u64) -> Result<(), RootError> {
        if self.stored_size == 0 || self.loaded_size == 0 || self.entry_offset >= self.loaded_size {
            return Err(RootError::InvalidFormat);
        }
        range(self.offset, self.stored_size, image_size)?;
        self.load_addr
            .checked_add(self.loaded_size)
            .ok_or(RootError::OutOfBounds)?;
        if self.compression != Compression::None
            && self.scratch_size
                < self
                    .stored_size
                    .checked_add(self.loaded_size)
                    .ok_or(RootError::OutOfBounds)?
        {
            return Err(RootError::InvalidFormat);
        }
        if self.compression == Compression::None
            && (self.scratch_size != 0
                || self.stored_size != self.loaded_size
                || self.stored_digest != self.loaded_digest)
        {
            return Err(RootError::InvalidFormat);
        }
        Ok(())
    }

    fn encode_compression(compression: Compression) -> u8 {
        match compression {
            Compression::None => 0,
            Compression::Lz4 => 1,
            Compression::Lzma => 2,
            Compression::Misa77 => 3,
        }
    }

    fn decode_role(role: u16) -> Result<BootstrapRole, RootError> {
        match role {
            1 => Ok(BootstrapRole::Postcar),
            2 => Ok(BootstrapRole::Mainstage),
            3 => Ok(BootstrapRole::First),
            _ => Err(RootError::InvalidFormat),
        }
    }

    fn decode_compression(compression: u8) -> Result<Compression, RootError> {
        match compression {
            0 => Ok(Compression::None),
            1 => Ok(Compression::Lz4),
            2 => Ok(Compression::Lzma),
            3 => Ok(Compression::Misa77),
            _ => Err(RootError::UnsupportedAlgorithm),
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "decodes the flat wire descriptor fields without an extra struct copy"
    )]
    fn from_wire_fields(
        role: u16,
        compression: u8,
        offset: u64,
        stored_size: u64,
        loaded_size: u64,
        load_addr: u64,
        entry_offset: u64,
        scratch_size: u64,
        stored_digest: [u8; 32],
        loaded_digest: [u8; 32],
    ) -> Result<Self, RootError> {
        let d = Self {
            role: Self::decode_role(role)?,
            compression: Self::decode_compression(compression)?,
            offset,
            stored_size,
            loaded_size,
            load_addr,
            entry_offset,
            scratch_size,
            stored_digest,
            loaded_digest,
        };
        d.validate(u64::MAX)?;
        Ok(d)
    }

    pub fn encode(&self) -> [u8; 160] {
        let wire = BootstrapWire {
            role: U16::new(self.role as u16),
            compression: Self::encode_compression(self.compression),
            reserved_3: [0; 5],
            offset: U64::new(self.offset),
            stored_size: U64::new(self.stored_size),
            loaded_size: U64::new(self.loaded_size),
            load_addr: U64::new(self.load_addr),
            entry_offset: U64::new(self.entry_offset),
            scratch_size: U64::new(self.scratch_size),
            stored_digest: self.stored_digest,
            loaded_digest: self.loaded_digest,
            reserved_120: [0; 40],
        };
        let mut b = [0; 160];
        b.copy_from_slice(wire.as_bytes());
        b
    }

    pub fn parse(b: &[u8]) -> Result<Self, RootError> {
        let wire = BootstrapWire::read_from_bytes(b).map_err(|_| RootError::InvalidFormat)?;
        if wire.reserved_3 != [0; 5] || wire.reserved_120 != [0; 40] {
            return Err(RootError::InvalidFormat);
        }
        Self::from_wire_fields(
            wire.role.get(),
            wire.compression,
            wire.offset.get(),
            wire.stored_size.get(),
            wire.loaded_size.get(),
            wire.load_addr.get(),
            wire.entry_offset.get(),
            wire.scratch_size.get(),
            wire.stored_digest,
            wire.loaded_digest,
        )
    }

    fn encode_compact(&self) -> [u8; COMPACT_DESCRIPTOR] {
        let wire = CompactBootstrapWire {
            role: U16::new(self.role as u16),
            compression: Self::encode_compression(self.compression),
            reserved: 0,
            offset: U64::new(self.offset),
            stored_size: U64::new(self.stored_size),
            loaded_size: U64::new(self.loaded_size),
            load_addr: U64::new(self.load_addr),
            entry_offset: U64::new(self.entry_offset),
            scratch_size: U64::new(self.scratch_size),
            stored_digest: self.stored_digest,
            loaded_digest: self.loaded_digest,
        };
        let mut b = [0; COMPACT_DESCRIPTOR];
        b.copy_from_slice(wire.as_bytes());
        b
    }

    fn parse_compact(b: &[u8]) -> Result<Self, RootError> {
        let wire =
            CompactBootstrapWire::read_from_bytes(b).map_err(|_| RootError::InvalidFormat)?;
        if wire.reserved != 0 {
            return Err(RootError::InvalidFormat);
        }
        Self::from_wire_fields(
            wire.role.get(),
            wire.compression,
            wire.offset.get(),
            wire.stored_size.get(),
            wire.loaded_size.get(),
            wire.load_addr.get(),
            wire.entry_offset.get(),
            wire.scratch_size.get(),
            wire.stored_digest,
            wire.loaded_digest,
        )
    }
}

/// How a platform starts a slot's mainstage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageStart {
    /// The platform maps or copies the stored bytes itself: uncompressed,
    /// page aligned in flash, entered at the first byte.
    Stored,
    /// The verified loader decodes the stage in a workspace of this size
    /// with the one codec the platform links. Entered at the first byte.
    Loaded {
        compression: Compression,
        workspace: u64,
    },
}

/// A stage a platform can run from a slot. RO selects with one for each stage
/// of a slot and the updater admits with the same, so an update cannot install
/// a stage RO refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StageContract {
    pub role: BootstrapRole,
    pub load_addr: u64,
    pub capacity: u64,
    pub start: StageStart,
}

impl StageContract {
    /// The stage of `root` for this contract, if this platform can run it. A slot for two
    /// SoCs has one for each, at different addresses.
    pub fn stage(&self, root: &Root) -> Option<BootstrapDescriptor> {
        root.descriptors
            .iter()
            .flatten()
            .find(|d| d.role == self.role && d.load_addr == self.load_addr)
            .copied()
            .filter(|d| d.loaded_size <= self.capacity)
            .filter(|d| match self.start {
                StageStart::Loaded {
                    compression,
                    workspace,
                } => {
                    let needed = match d.compression {
                        Compression::None => d.loaded_size,
                        _ => d.scratch_size,
                    };
                    (d.compression == Compression::None || d.compression == compression)
                        && needed <= workspace
                        && d.entry_offset == 0
                }
                StageStart::Stored => {
                    d.compression == Compression::None
                        && d.offset.is_multiple_of(4096)
                        // The immutable page tables map the first page after the root sector.
                        && (self.role != BootstrapRole::First || d.offset == crate::slot_state::SECTOR_SIZE as u64)
                        && d.entry_offset == 0
                }
            })
    }
}

/// The stages *this CPU* needs. A multi-generation image can have two
/// alternative reset bodies, but a pre-RAM entry always needs both successors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotContract {
    Single(StageContract),
    Chain([StageContract; MAX_BOOTSTRAP]),
}

impl SlotContract {
    pub const fn entry(&self) -> &StageContract {
        match self {
            Self::Single(entry) => entry,
            Self::Chain([entry, ..]) => entry,
        }
    }

    /// RO, the builder and both installers enforce the same entry rules.
    /// RO hashes when loading. An installer checks all stored bytes before erase.
    pub fn admit(
        &self,
        root: &Root,
        mut intact: impl FnMut(&BootstrapDescriptor) -> bool,
    ) -> Option<BootstrapDescriptor> {
        use BootstrapRole::{First, Mainstage, Postcar};
        let entry = self.entry().stage(root)?;
        match self {
            Self::Single(body) => {
                // The reset vector lies at the very end. A short copy would
                // leave part of the previous image executable.
                if body.role != Mainstage
                    || (matches!(body.start, StageStart::Loaded { .. })
                        && entry.loaded_size != body.capacity)
                {
                    return None;
                }
                match &root.descriptors {
                    [Some(_), None, None] => {}
                    [Some(a), Some(b), None]
                        if a.role == Mainstage
                            && b.role == Mainstage
                            && a.load_addr != b.load_addr => {}
                    _ => return None,
                }
            }
            Self::Chain([first, postcar, main]) => {
                if (first.role, postcar.role, main.role) != (First, Postcar, Mainstage)
                    || !intact(&postcar.stage(root)?)
                    || !intact(&main.stage(root)?)
                {
                    return None;
                }
            }
        }
        intact(&entry).then_some(entry)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectoryRef {
    pub offset: u64,
    pub size: u64,
    pub digest: [u8; 32],
}
impl DirectoryRef {
    pub fn validate(&self, image_size: u64, max_size: u64) -> Result<(), RootError> {
        if self.size == 0 || self.size > max_size {
            return Err(RootError::OutOfBounds);
        }
        range(self.offset, self.size, image_size)
    }
    fn from_wire_fields(
        offset: u64,
        size: u64,
        digest: [u8; 32],
        revision: u32,
    ) -> Result<Self, RootError> {
        if revision != DIRECTORY_REVISION {
            return Err(RootError::UnsupportedVersion);
        }
        let r = Self {
            offset,
            size,
            digest,
        };
        r.validate(u64::MAX, u64::MAX)?;
        Ok(r)
    }
    pub fn encode(&self) -> [u8; 64] {
        let wire = DirectoryWire {
            offset: U64::new(self.offset),
            size: U64::new(self.size),
            digest: self.digest,
            revision: U32::new(DIRECTORY_REVISION),
            reserved: [0; 12],
        };
        let mut b = [0; 64];
        b.copy_from_slice(wire.as_bytes());
        b
    }
    pub fn parse(b: &[u8]) -> Result<Self, RootError> {
        let wire = DirectoryWire::read_from_bytes(b).map_err(|_| RootError::InvalidFormat)?;
        if wire.reserved != [0; 12] {
            return Err(RootError::InvalidFormat);
        }
        Self::from_wire_fields(
            wire.offset.get(),
            wire.size.get(),
            wire.digest,
            wire.revision.get(),
        )
    }
    fn encode_compact(&self) -> [u8; 52] {
        let wire = CompactDirectoryWire {
            offset: U64::new(self.offset),
            size: U64::new(self.size),
            digest: self.digest,
            revision: U32::new(DIRECTORY_REVISION),
        };
        let mut b = [0; 52];
        b.copy_from_slice(wire.as_bytes());
        b
    }
    fn parse_compact(b: &[u8]) -> Result<Self, RootError> {
        let wire = CompactDirectoryWire::ref_from_bytes(b).map_err(|_| RootError::InvalidFormat)?;
        Self::from_wire_fields(
            wire.offset.get(),
            wire.size.get(),
            wire.digest,
            wire.revision.get(),
        )
    }
    /// Verify this exact stable buffer before parsing it. Reference provenance
    /// must come from an authenticated root or protected family handoff.
    pub fn verify_bytes(&self, bytes: &[u8]) -> Result<(), RootError> {
        if u64::try_from(bytes.len()).ok() != Some(self.size) {
            return Err(RootError::OutOfBounds);
        }
        verify_digest(bytes, &self.digest)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Root {
    pub security_version: u64,
    pub fw_version: u32,
    pub image_family: [u8; 16],
    pub key_id: u32,
    pub descriptors: [Option<BootstrapDescriptor>; MAX_BOOTSTRAP],
    pub directory: DirectoryRef,
    pub signature: [u8; SIGNATURE_SIZE],
}
impl Root {
    /// A third descriptor needs the compact encoding. Keep existing one- and
    /// two-stage images readable by their installed RO.
    pub const fn version(stages: usize) -> u16 {
        if stages == MAX_BOOTSTRAP {
            THREE_STAGES
        } else {
            ROOT_VERSION
        }
    }

    fn encode_v2(&self, header: &RootWire) -> [u8; ROOT_SIZE] {
        let mut b = [0; ROOT_SIZE];
        b[..64].copy_from_slice(header.as_bytes());
        if let Some(d) = &self.descriptors[0] {
            b[64..224].copy_from_slice(&d.encode());
        }
        if let Some(d) = &self.descriptors[1] {
            b[224..384].copy_from_slice(&d.encode());
        }
        b[384..SIGNED_SIZE].copy_from_slice(&self.directory.encode());
        b[SIGNED_SIZE..].copy_from_slice(&self.signature);
        b
    }

    fn encode_v3(&self, header: &RootWire) -> [u8; ROOT_SIZE] {
        let mut b = [0; ROOT_SIZE];
        b[..COMPACT_HEADER].copy_from_slice(&header.as_bytes()[..COMPACT_HEADER]);
        if let Some(d) = &self.descriptors[0] {
            b[COMPACT_HEADER..COMPACT_HEADER + COMPACT_DESCRIPTOR]
                .copy_from_slice(&d.encode_compact());
        }
        if let Some(d) = &self.descriptors[1] {
            b[COMPACT_HEADER + COMPACT_DESCRIPTOR..COMPACT_HEADER + 2 * COMPACT_DESCRIPTOR]
                .copy_from_slice(&d.encode_compact());
        }
        if let Some(d) = &self.descriptors[2] {
            b[COMPACT_HEADER + 2 * COMPACT_DESCRIPTOR..DIRECTORY_AT]
                .copy_from_slice(&d.encode_compact());
        }
        b[DIRECTORY_AT..SIGNED_SIZE].copy_from_slice(&self.directory.encode_compact());
        b[SIGNED_SIZE..].copy_from_slice(&self.signature);
        b
    }

    pub fn encode(&self) -> [u8; ROOT_SIZE] {
        let count = usize::from(self.descriptors[0].is_some())
            + usize::from(self.descriptors[1].is_some())
            + usize::from(self.descriptors[2].is_some());
        let compact = count == MAX_BOOTSTRAP;
        let header = RootWire {
            magic: ROOT_MAGIC,
            version: U16::new(Self::version(count)),
            header_len: U16::new(if self.descriptors[2].is_some() {
                COMPACT_HEADER as u16
            } else {
                64
            }),
            root_size: U32::new(ROOT_SIZE as u32),
            security_version: U64::new(self.security_version),
            image_family: self.image_family,
            key_id: U32::new(self.key_id),
            fw_version: U32::new(self.fw_version),
            reserved: [0; 16],
        };
        if compact {
            self.encode_v3(&header)
        } else {
            self.encode_v2(&header)
        }
    }

    fn parse_v2(
        wire: &RootWire,
        b: &[u8],
    ) -> Result<([Option<BootstrapDescriptor>; MAX_BOOTSTRAP], DirectoryRef), RootError> {
        if wire.header_len.get() != 64 || wire.reserved != [0; 16] {
            return Err(RootError::InvalidFormat);
        }
        let mut descriptors = [None; MAX_BOOTSTRAP];
        let s0 = &b[64..224];
        if s0 != [0; 160] {
            descriptors[0] = Some(BootstrapDescriptor::parse(s0)?);
        }
        let s1 = &b[224..384];
        if s1 != [0; 160] {
            descriptors[1] = Some(BootstrapDescriptor::parse(s1)?);
        }
        if descriptors[0].is_none() && descriptors[1].is_some() {
            return Err(RootError::InvalidFormat);
        }
        let directory = DirectoryRef::parse(&b[384..SIGNED_SIZE])?;
        Ok((descriptors, directory))
    }

    fn parse_v3(
        wire: &RootWire,
        b: &[u8],
    ) -> Result<([Option<BootstrapDescriptor>; MAX_BOOTSTRAP], DirectoryRef), RootError> {
        if wire.header_len.get() != COMPACT_HEADER as u16 {
            return Err(RootError::InvalidFormat);
        }
        let descriptors = [
            Some(BootstrapDescriptor::parse_compact(
                &b[COMPACT_HEADER..COMPACT_HEADER + COMPACT_DESCRIPTOR],
            )?),
            Some(BootstrapDescriptor::parse_compact(
                &b[COMPACT_HEADER + COMPACT_DESCRIPTOR..COMPACT_HEADER + 2 * COMPACT_DESCRIPTOR],
            )?),
            Some(BootstrapDescriptor::parse_compact(
                &b[COMPACT_HEADER + 2 * COMPACT_DESCRIPTOR..DIRECTORY_AT],
            )?),
        ];
        let directory = DirectoryRef::parse_compact(&b[DIRECTORY_AT..SIGNED_SIZE])?;
        Ok((descriptors, directory))
    }

    pub fn parse(b: &[u8]) -> Result<Self, RootError> {
        if b.len() != ROOT_SIZE {
            return Err(RootError::InvalidFormat);
        }
        let (wire, _) = RootWire::ref_from_prefix(b).map_err(|_| RootError::InvalidFormat)?;
        if wire.magic != ROOT_MAGIC || wire.root_size.get() != ROOT_SIZE as u32 {
            return Err(RootError::InvalidFormat);
        }
        let version = u16::from_le_bytes([b[8], b[9]]);
        let (descriptors, directory) = match version {
            ROOT_VERSION => Self::parse_v2(wire, b)?,
            THREE_STAGES => Self::parse_v3(wire, b)?,
            _ => return Err(RootError::UnsupportedVersion),
        };
        Ok(Self {
            security_version: wire.security_version.get(),
            fw_version: wire.fw_version.get(),
            image_family: wire.image_family,
            key_id: wire.key_id.get(),
            descriptors,
            directory,
            signature: b[SIGNED_SIZE..].try_into().unwrap(),
        })
    }
}

/// All fields must originate in protected platform configuration, not the image.
pub struct RootPolicy<'a> {
    pub image_family: [u8; 16],
    pub minimum_security_version: u64,
    pub image_size: u64,
    pub max_directory_size: u64,
    pub keys: &'a [VerificationKey],
}
#[derive(Debug, Clone, Copy)]
pub struct AuthenticatedRoot(Root);
impl AuthenticatedRoot {
    pub fn root(&self) -> &Root {
        &self.0
    }
    pub fn descriptors(&self) -> &[Option<BootstrapDescriptor>; MAX_BOOTSTRAP] {
        &self.0.descriptors
    }
    pub fn directory(&self) -> &DirectoryRef {
        &self.0.directory
    }
}

pub fn authenticate_root(
    policy: &RootPolicy<'_>,
    bytes: &[u8],
) -> Result<AuthenticatedRoot, RootError> {
    let root = Root::parse(bytes)?;
    if root.image_family != policy.image_family
        || root.security_version < policy.minimum_security_version
    {
        return Err(RootError::PolicyRejected);
    }
    root.directory
        .validate(policy.image_size, policy.max_directory_size)?;
    // Plain slice iteration keeps the bounded loop visible to Kani.
    for d in &root.descriptors {
        let Some(d) = d else { continue };
        d.validate(policy.image_size)?;
    }
    // Current protected anchor keys have u8 IDs. Reject rather than truncate.
    let key_id = u8::try_from(root.key_id).map_err(|_| RootError::PolicyRejected)?;
    // Exactly one protected key may carry the ID; duplicates are ambiguous.
    let mut key = None;
    for k in policy.keys {
        if k.key_id == key_id {
            if key.is_some() {
                return Err(RootError::PolicyRejected);
            }
            key = Some(k);
        }
    }
    let key = key.ok_or(RootError::PolicyRejected)?;
    // Revision 2 carries P-384 signatures; a key for anything else mismatches.
    let sig = Signature::ecdsa_p384(key_id, root.signature);
    fstart_crypto::verify::verify_signature(&bytes[..SIGNED_SIZE], &sig, key).map_err(
        |e| match e {
            fstart_crypto::verify::VerifyError::UnsupportedAlgorithm
            | fstart_crypto::verify::VerifyError::AlgorithmMismatch => {
                RootError::UnsupportedAlgorithm
            }
            _ => RootError::SignatureInvalid,
        },
    )?;
    Ok(AuthenticatedRoot(root))
}

pub fn verify_digest(bytes: &[u8], expected: &[u8; 32]) -> Result<(), RootError> {
    fstart_crypto::digest::verify_digest_set(
        bytes,
        &fstart_core::ffs::DigestSet {
            sha256: Some(*expected),
            sha3_256: None,
        },
    )
    .map_err(|e| match e {
        fstart_crypto::digest::DigestError::NoAlgorithmAvailable => RootError::UnsupportedAlgorithm,
        _ => RootError::DigestMismatch,
    })
}
fn range(offset: u64, size: u64, limit: u64) -> Result<(), RootError> {
    if offset.checked_add(size).is_some_and(|end| end <= limit) {
        Ok(())
    } else {
        Err(RootError::OutOfBounds)
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;
    use fstart_core::ffs::SignatureKind;
    use fstart_core::ffs::TRUST_MAX_KEYS;
    use fstart_crypto::verify::VerifyError;

    fn in_bounds(offset: u64, size: u64, limit: u64) -> bool {
        u128::from(offset) + u128::from(size) <= u128::from(limit)
    }

    #[kani::proof]
    fn verify_bootstrap_descriptor_parse_encode_round_trip() {
        let bytes: [u8; 160] = kani::any();
        if let Ok(d) = BootstrapDescriptor::parse(&bytes) {
            kani::cover!(d.compression != Compression::None, "compressed descriptor");
            kani::cover!(d.compression == Compression::None, "stored descriptor");
            assert!(d.validate(u64::MAX).is_ok());
            assert!(d.stored_size != 0 && d.entry_offset < d.loaded_size);
            assert!(in_bounds(d.offset, d.stored_size, u64::MAX));
            assert!(in_bounds(d.load_addr, d.loaded_size, u64::MAX));
            // Reserved bytes are zero, so encoding reproduces the wire exactly.
            assert!(d.encode() == bytes);
        }
        // Any other length is rejected without panicking.
        let len: usize = kani::any_where(|&l| l < bytes.len());
        assert!(BootstrapDescriptor::parse(&bytes[..len]).is_err());
    }

    #[kani::proof]
    fn verify_bootstrap_descriptor_validate_encode_parse_round_trip() {
        let bytes: [u8; 160] = kani::any();
        let Ok(d) = BootstrapDescriptor::parse(&bytes) else {
            return;
        };
        // Re-encode any accepted descriptor after symbolic field updates.
        let mut e = d;
        e.offset = kani::any();
        e.stored_size = kani::any();
        e.loaded_size = kani::any();
        e.load_addr = kani::any();
        e.entry_offset = kani::any();
        e.scratch_size = kani::any();
        e.stored_digest = kani::any();
        e.loaded_digest = kani::any();
        let image_size: u64 = kani::any();
        if e.validate(image_size).is_ok() {
            kani::cover!(true, "updated descriptor accepted");
            kani::cover!(
                e.compression == Compression::None,
                "stored descriptor accepted"
            );
            assert!(in_bounds(e.offset, e.stored_size, image_size));
            if e.compression != Compression::None {
                assert!(
                    u128::from(e.scratch_size)
                        >= u128::from(e.stored_size) + u128::from(e.loaded_size)
                );
            } else {
                assert!(e.scratch_size == 0 && e.stored_size == e.loaded_size);
                assert!(e.stored_digest == e.loaded_digest);
            }
            assert_eq!(BootstrapDescriptor::parse(&e.encode()), Ok(e));
        } else {
            kani::cover!(
                e.compression == Compression::None
                    && e.stored_size != 0
                    && e.stored_size == e.loaded_size
                    && e.entry_offset < e.loaded_size
                    && in_bounds(e.offset, e.stored_size, image_size)
                    && in_bounds(e.load_addr, e.loaded_size, u64::MAX)
                    && e.scratch_size == 0
                    && e.stored_digest != e.loaded_digest,
                "stored descriptor rejected only for mismatched digests"
            );
        }
    }

    #[kani::proof]
    fn verify_directory_ref_parse_validate_encode_round_trip() {
        let bytes: [u8; 64] = kani::any();
        if let Ok(r) = DirectoryRef::parse(&bytes) {
            kani::cover!(true, "directory reference accepted");
            assert!(r.size != 0 && in_bounds(r.offset, r.size, u64::MAX));
            assert!(r.encode() == bytes);
        }
        let r = DirectoryRef {
            offset: kani::any(),
            size: kani::any(),
            digest: kani::any(),
        };
        let image_size: u64 = kani::any();
        let max_size: u64 = kani::any();
        let valid = r.size != 0 && r.size <= max_size && in_bounds(r.offset, r.size, image_size);
        assert_eq!(r.validate(image_size, max_size).is_ok(), valid);
        if valid {
            assert_eq!(DirectoryRef::parse(&r.encode()), Ok(r));
        }
        let len: usize = kani::any_where(|&l| l < bytes.len());
        assert!(DirectoryRef::parse(&bytes[..len]).is_err());
    }

    fn check_root_parse_round_trip(bytes: [u8; ROOT_SIZE]) -> Option<Root> {
        let Ok(root) = Root::parse(&bytes) else {
            return None;
        };
        assert!(bytes[..8] == ROOT_MAGIC);
        assert!(
            root.fw_version == u32::from_le_bytes([bytes[44], bytes[45], bytes[46], bytes[47]])
        );
        if root.descriptors[2].is_none() {
            assert!(bytes[48..64] == [0; 16]);
        }
        // Slots fill in order; an empty slot is all-zero on the wire.
        assert!(root.descriptors[0].is_some() || root.descriptors[1].is_none());
        assert!(root.descriptors[1].is_some() || root.descriptors[2].is_none());
        for (i, d) in root.descriptors.iter().enumerate() {
            match d {
                Some(d) => assert!(d.validate(u64::MAX).is_ok()),
                None if i < 2 => {
                    let j: usize = kani::any_where(|&j| j < 160);
                    assert!(bytes[64 + i * 160 + j] == 0);
                }
                None => assert!(root.descriptors[2].is_none()),
            }
        }
        assert!(root.directory.validate(u64::MAX, u64::MAX).is_ok());
        // Quantifying over an arbitrary byte index proves exact equality across
        // all 544 bytes without unwinding a 544-step `memcmp` loop in CBMC.
        let encoded = root.encode();
        let idx: usize = kani::any_where(|&idx| idx < ROOT_SIZE);
        assert!(encoded[idx] == bytes[idx]);
        Some(root)
    }

    /// Unreachable-branch stubs: each version-partitioned proof stubs the
    /// inactive wire-version parser/encoder with `unreachable!()` so CBMC
    /// proves that branch is dead under the version assumption without
    /// symbolically executing both wire formats into one SAT graph.
    fn unreachable_parse(
        _: &RootWire,
        _: &[u8],
    ) -> Result<([Option<BootstrapDescriptor>; MAX_BOOTSTRAP], DirectoryRef), RootError> {
        unreachable!("inactive root wire version must be unreachable")
    }

    fn unreachable_encode(_: &Root, _: &RootWire) -> [u8; ROOT_SIZE] {
        unreachable!("inactive root wire version must be unreachable")
    }

    #[kani::proof]
    #[kani::stub(Root::parse_v3, unreachable_parse)]
    #[kani::stub(Root::encode_v3, unreachable_encode)]
    fn verify_root_parse_enforces_layout_and_round_trips() {
        let mut bytes: [u8; ROOT_SIZE] = kani::any();
        bytes[8] = ROOT_VERSION as u8;
        bytes[9] = (ROOT_VERSION >> 8) as u8;
        if let Some(root) = check_root_parse_round_trip(bytes) {
            kani::cover!(
                root.descriptors[1].is_some() && root.descriptors[2].is_none(),
                "root with two descriptors"
            );
            kani::cover!(root.descriptors[0].is_none(), "root without descriptors");
        }
    }

    #[kani::proof]
    #[kani::stub(Root::parse_v2, unreachable_parse)]
    #[kani::stub(Root::encode_v2, unreachable_encode)]
    fn verify_root_parse_v3_enforces_layout_and_round_trips() {
        let mut bytes: [u8; ROOT_SIZE] = kani::any();
        bytes[8] = THREE_STAGES as u8;
        bytes[9] = (THREE_STAGES >> 8) as u8;
        if let Some(root) = check_root_parse_round_trip(bytes) {
            kani::cover!(root.descriptors[2].is_some(), "root with three descriptors");
        }
    }

    #[kani::proof]
    #[kani::stub(Root::parse_v2, unreachable_parse)]
    #[kani::stub(Root::parse_v3, unreachable_parse)]
    fn verify_root_parse_rejects_unsupported_version() {
        let bytes: [u8; ROOT_SIZE] = kani::any();
        let version = u16::from_le_bytes([bytes[8], bytes[9]]);
        kani::assume(version != ROOT_VERSION && version != THREE_STAGES);
        assert!(Root::parse(&bytes).is_err());
    }

    #[kani::proof]
    fn verify_root_parse_rejects_wrong_length() {
        let bytes: [u8; ROOT_SIZE + 1] = kani::any();
        let len: usize = kani::any_where(|&l| l <= ROOT_SIZE + 1 && l != ROOT_SIZE);
        assert_eq!(Root::parse(&bytes[..len]), Err(RootError::InvalidFormat));
    }

    /// What `authenticate_root` passed to signature verification, and what
    /// the (stubbed) cryptography answered.
    #[derive(Clone, Copy)]
    struct VerifyCall {
        message: *const u8,
        message_len: usize,
        key: *const VerificationKey,
        key_id: u8,
        kind: SignatureKind,
        signature: [u8; SIGNATURE_SIZE],
        result: Result<(), VerifyError>,
    }

    static mut CALLS: usize = 0;
    static mut CALL: Option<VerifyCall> = None;

    /// Signature checking is cryptography, not policy: any outcome is
    /// possible. The call and its outcome are recorded for the harness.
    fn verify_signature_stub(
        message: &[u8],
        signature: &Signature,
        key: &VerificationKey,
    ) -> Result<(), VerifyError> {
        let result = match kani::any::<u8>() {
            0 => Ok(()),
            1 => Err(VerifyError::InvalidSignature),
            2 => Err(VerifyError::AlgorithmMismatch),
            3 => Err(VerifyError::UnsupportedAlgorithm),
            _ => Err(VerifyError::InvalidKey),
        };
        // SAFETY: Kani harnesses are single-threaded.
        unsafe {
            CALLS += 1;
            CALL = Some(VerifyCall {
                message: message.as_ptr(),
                message_len: message.len(),
                key,
                key_id: signature.key_id,
                kind: signature.kind,
                signature: signature.bytes,
                result,
            });
        }
        result
    }

    fn any_key() -> VerificationKey {
        VerificationKey {
            key_id: kani::any(),
            algorithm: kani::any(),
            _pad: kani::any(),
            key: kani::any(),
        }
    }

    fn any_role() -> BootstrapRole {
        match kani::any::<u8>() {
            0 => BootstrapRole::Postcar,
            1 => BootstrapRole::Mainstage,
            _ => BootstrapRole::First,
        }
    }

    fn any_compression() -> Compression {
        match kani::any::<u8>() {
            0 => Compression::None,
            1 => Compression::Lz4,
            2 => Compression::Lzma,
            _ => Compression::Misa77,
        }
    }

    fn any_descriptor() -> Option<BootstrapDescriptor> {
        if !kani::any::<bool>() {
            return None;
        }
        Some(BootstrapDescriptor {
            role: any_role(),
            compression: any_compression(),
            offset: kani::any(),
            stored_size: kani::any(),
            loaded_size: kani::any(),
            load_addr: kani::any(),
            entry_offset: kani::any(),
            scratch_size: kani::any(),
            stored_digest: kani::any(),
            loaded_digest: kani::any(),
        })
    }

    fn any_root_error() -> RootError {
        match kani::any::<u8>() {
            0 => RootError::InvalidFormat,
            1 => RootError::UnsupportedVersion,
            2 => RootError::UnsupportedAlgorithm,
            3 => RootError::OutOfBounds,
            4 => RootError::DigestMismatch,
            5 => RootError::PolicyRejected,
            _ => RootError::SignatureInvalid,
        }
    }

    static mut PARSE_CALLS: usize = 0;
    static mut PARSE_ARG: Option<(*const u8, usize)> = None;
    static mut PARSED_RESULT: Option<Result<Root, RootError>> = None;

    /// Sound over-approximation of `Root::parse` (which is verified separately
    /// for all wire versions by `verify_root_parse_*`): returns either any
    /// `RootError` or an unconstrained `Root` carrying the input slice's
    /// trailing signature bytes (guaranteed by `Root::parse`'s round-trip proof).
    fn parse_root_stub(b: &[u8]) -> Result<Root, RootError> {
        let res = if b.len() == ROOT_SIZE && kani::any::<bool>() {
            Ok(Root {
                security_version: kani::any(),
                fw_version: kani::any(),
                image_family: kani::any(),
                key_id: kani::any(),
                descriptors: [any_descriptor(), any_descriptor(), any_descriptor()],
                directory: DirectoryRef {
                    offset: kani::any(),
                    size: kani::any(),
                    digest: kani::any(),
                },
                signature: b[SIGNED_SIZE..].try_into().unwrap(),
            })
        } else {
            Err(any_root_error())
        };
        // SAFETY: Kani harnesses are single-threaded.
        unsafe {
            PARSE_CALLS += 1;
            PARSE_ARG = Some((b.as_ptr(), b.len()));
            PARSED_RESULT = Some(res);
        }
        res
    }

    /// `authenticate_root` succeeds exactly when the root parses, satisfies
    /// family, version, directory and descriptor policy, names exactly one
    /// protected key, and that key's signature check over the exact signed
    /// bytes succeeds. Policy failures never reach the cryptography.
    ///
    /// Stubs the separately-proven `Root::parse` with a sound over-approximation
    /// (any `Root` with `bytes[SIGNED_SIZE..]` as signature, or any `RootError`),
    /// proving policy enforcement across v2, v3, and arbitrary descriptors in
    /// one bounded proof.
    #[kani::proof]
    #[kani::unwind(6)]
    #[kani::stub(Root::parse, parse_root_stub)]
    #[kani::stub(fstart_crypto::verify::verify_signature, verify_signature_stub)]
    fn verify_authenticate_root_enforces_policy() {
        let bytes: [u8; ROOT_SIZE] = kani::any();
        let keys: [VerificationKey; TRUST_MAX_KEYS] = core::array::from_fn(|_| any_key());
        let key_count: usize = kani::any_where(|&n| n <= TRUST_MAX_KEYS);
        let policy = RootPolicy {
            image_family: kani::any(),
            minimum_security_version: kani::any(),
            image_size: kani::any(),
            max_directory_size: kani::any(),
            keys: &keys[..key_count],
        };
        let result = authenticate_root(&policy, &bytes);
        // SAFETY: Kani harnesses are single-threaded.
        let (parse_calls, parse_arg, parsed, calls, call) =
            unsafe { (PARSE_CALLS, PARSE_ARG, PARSED_RESULT, CALLS, CALL) };
        assert!(parse_calls == 1);
        let (parse_ptr, parse_len) = parse_arg.unwrap();
        assert!(core::ptr::eq(parse_ptr, bytes.as_ptr()));
        assert_eq!(parse_len, ROOT_SIZE);
        let parsed = parsed.unwrap();
        assert!(calls <= 1);

        // Independent policy model over the (separately proven) parser.
        let mut selected = None;
        let mut policy_ok = false;
        if let Ok(root) = parsed {
            let mut matching = 0;
            for (i, k) in keys.iter().enumerate() {
                if i < key_count && u32::from(k.key_id) == root.key_id {
                    matching += 1;
                    selected = Some(i);
                }
            }
            policy_ok = root.image_family == policy.image_family
                && root.security_version >= policy.minimum_security_version
                && root.directory.size != 0
                && root.directory.size <= policy.max_directory_size
                && in_bounds(
                    root.directory.offset,
                    root.directory.size,
                    policy.image_size,
                )
                && root
                    .descriptors
                    .iter()
                    .flatten()
                    .all(|d| d.validate(policy.image_size).is_ok())
                && matching == 1;
        }

        let Some(call) = call else {
            assert!(!policy_ok);
            assert!(result.is_err());
            kani::cover!(result.is_err(), "policy rejection before cryptography");
            return;
        };
        assert!(policy_ok);
        let i = selected.unwrap();
        assert!(core::ptr::eq(call.key, &keys[i]));
        assert!(core::ptr::eq(call.message, bytes.as_ptr()));
        assert_eq!(call.message_len, SIGNED_SIZE);
        assert_eq!(call.key_id, keys[i].key_id);
        assert!(call.kind == SignatureKind::EcdsaP384);
        assert!(call.signature == bytes[SIGNED_SIZE..]);
        match call.result {
            Ok(()) => {
                let auth = result.unwrap();
                kani::cover!(
                    auth.root().descriptors[0].is_some() && key_count == TRUST_MAX_KEYS,
                    "authenticated root with descriptor and full key table"
                );
                kani::cover!(
                    auth.root().descriptors[2].is_some(),
                    "authenticated root with three descriptors"
                );
                assert!(Ok(*auth.root()) == parsed);
                let dir = auth.directory();
                assert!(dir.size != 0 && dir.size <= policy.max_directory_size);
                assert!(in_bounds(dir.offset, dir.size, policy.image_size));
                for d in auth.descriptors().iter().flatten() {
                    assert!(in_bounds(d.offset, d.stored_size, policy.image_size));
                }
            }
            Err(VerifyError::UnsupportedAlgorithm | VerifyError::AlgorithmMismatch) => {
                assert_eq!(result.unwrap_err(), RootError::UnsupportedAlgorithm);
            }
            Err(_) => {
                kani::cover!(true, "signature rejected");
                assert_eq!(result.unwrap_err(), RootError::SignatureInvalid);
            }
        }
    }
}
