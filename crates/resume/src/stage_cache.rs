//! The slot format of the S3 stage cache.
//!
//! On cold boot a stage is verified from flash and its compressed FFS body
//! copied into a reserved DRAM slot. On S3 resume the stage is re-loaded
//! from that slot instead of flash, through the same verified
//! [`fstart_load::load_bootstrap`] path with the descriptor's
//! `offset` re-pointed at the slot. Resume therefore re-authenticates the
//! stage bytes (stored digest, LZ4, loaded digest) against the freshly
//! authenticated descriptor, and a flash update while suspended fails the
//! stored digest instead of silently resuming a mixed-revision image.
//!
//! The cache is an optimization and a coherence anchor, never a trust bypass:
//! the digests in the authenticated descriptor are what bind a slot to the
//! image. Callers treat "no valid slot" on resume as fatal and reset to a
//! clean cold boot.

use fstart_core::services::BootMedia;
use fstart_core::services::boot_media::SubRegion;

use fstart_ffs::root::BootstrapDescriptor;
use zerocopy::byteorder::{LE, U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

use fstart_load::{
    Codec, Measurement, MemoryPolicy, VerifiedExecutable, load_bootstrap, load_bootstrap_into,
};

/// Slot header magic, the bytes `FSCC` read little-endian.
pub const STAGE_CACHE_MAGIC: u32 = u32::from_le_bytes(*b"FSCC");
/// Wire version of the slot header.
pub const STAGE_CACHE_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned)]
#[repr(C)]
struct CacheHeader {
    magic: U32<LE>,
    version: U32<LE>,
    stored_size: U64<LE>,
    loaded_size: U64<LE>,
    role: u8,
    reserved: [u8; 7],
}

/// Header size preceding the cached compressed body.
pub const STAGE_CACHE_HEADER_LEN: usize = core::mem::size_of::<CacheHeader>();

const _: () = assert!(STAGE_CACHE_HEADER_LEN == 32);

/// Which stage a slot holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CachedStage {
    Postcar,
    Mainstage,
    Smm,
}

impl CachedStage {
    /// The firmware store entry holding this stage's slot.
    pub const fn tag(self) -> fstart_store::Tag {
        match self {
            Self::Postcar => fstart_store::tag::STAGE_CACHE_POSTCAR,
            Self::Mainstage => fstart_store::tag::STAGE_CACHE_RAMSTAGE,
            Self::Smm => fstart_store::tag::STAGE_CACHE_SMM,
        }
    }

    /// Role byte stored in the slot header.
    pub const fn role_byte(self) -> u8 {
        match self {
            Self::Postcar => 1,
            Self::Mainstage => 2,
            Self::Smm => 3,
        }
    }

    /// Human-readable name for logs.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Postcar => "postcar",
            Self::Mainstage => "ramstage",
            Self::Smm => "smm",
        }
    }
}

/// Why a slot could not be stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheError {
    /// The slot is smaller than the header plus the stage body.
    SlotTooSmall,
    /// The source media could not supply the declared body.
    Media,
}

/// Validate a slot header against `stage`; returns the typed header.
fn valid_header(bytes: &[u8], stage: CachedStage) -> Option<CacheHeader> {
    let (header, _) = CacheHeader::read_from_prefix(bytes).ok()?;
    (header.magic.get() == STAGE_CACHE_MAGIC
        && header.version.get() == STAGE_CACHE_VERSION
        && header.role == stage.role_byte()
        && header.reserved == [0; 7]
        && header.stored_size.get() != 0)
        .then_some(header)
}

/// Copy the compressed stage body from `source` into `slot` and seal the
/// header. On any error the slot is left invalid (magic cleared).
///
/// The caller guarantees `slot` is writable reserved RAM of at least
/// [`STAGE_CACHE_HEADER_LEN`] + `descriptor.stored_size` bytes. The bootblock
/// calls this while DRAM writes are uncached, so the copy survives the CAR
/// teardown `INVD`; the postcar calls it with caching already enabled.
///
/// No digest is checked here: the body is only consumed through
/// [`load_from_slot`], which re-verifies it against the same authenticated
/// descriptor.
pub fn store(
    slot: &mut [u8],
    stage: CachedStage,
    source: &(impl BootMedia + ?Sized),
    descriptor: &BootstrapDescriptor,
) -> Result<(), CacheError> {
    // Invalidate the old header before any fallible size or media operation.
    if let Some(magic) = slot.get_mut(..core::mem::size_of::<u32>()) {
        magic.fill(0);
    }
    let stored = usize::try_from(descriptor.stored_size).map_err(|_| CacheError::SlotTooSmall)?;
    let required = STAGE_CACHE_HEADER_LEN
        .checked_add(stored)
        .ok_or(CacheError::SlotTooSmall)?;
    if slot.len() < required {
        return Err(CacheError::SlotTooSmall);
    }
    let body = &mut slot[STAGE_CACHE_HEADER_LEN..STAGE_CACHE_HEADER_LEN + stored];
    let offset = usize::try_from(descriptor.offset).map_err(|_| CacheError::Media)?;
    match source.read_at(offset, body) {
        Ok(read) if read == stored => {}
        _ => return Err(CacheError::Media),
    }
    let header = CacheHeader {
        magic: U32::new(0),
        version: U32::new(STAGE_CACHE_VERSION),
        stored_size: U64::new(descriptor.stored_size),
        loaded_size: U64::new(descriptor.loaded_size),
        role: stage.role_byte(),
        reserved: [0; 7],
    };
    slot[..STAGE_CACHE_HEADER_LEN].copy_from_slice(header.as_bytes());
    // Magic last: a valid header implies a complete body.
    slot[..core::mem::size_of::<u32>()].copy_from_slice(&STAGE_CACHE_MAGIC.to_le_bytes());
    // A chipset's cold memory test can enable WB before this copy. Explicitly
    // write back the slot so CAR teardown's INVD cannot discard the body.
    #[cfg(all(any(target_arch = "x86", target_arch = "x86_64"), target_os = "none"))]
    unsafe {
        core::arch::asm!("mfence", options(nostack, preserves_flags));
        // The slot need not start on a line: step from the line it is in.
        let start = slot.as_ptr() as usize;
        for line in (start & !63..start + required).step_by(64) {
            core::arch::asm!("clflush [{}]", in(reg) line, options(nostack, preserves_flags));
        }
        core::arch::asm!("mfence", options(nostack, preserves_flags));
    }
    Ok(())
}

/// A complete cold-boot publication, used only to gate S3 advertisement. The
/// resume loader still authenticates the full cached body against the root.
pub fn has_complete_slot(slot: &impl BootMedia, stage: CachedStage) -> bool {
    let mut bytes = [0; STAGE_CACHE_HEADER_LEN];
    if slot.read_at(0, &mut bytes).ok() != Some(bytes.len()) {
        return false;
    }
    let Some(header) = valid_header(&bytes, stage) else {
        return false;
    };
    (STAGE_CACHE_HEADER_LEN as u64)
        .checked_add(header.stored_size.get())
        .is_some_and(|end| end <= slot.size() as u64)
}

/// Load a stage from a validated slot through the standard verified loader.
///
/// `slot_media` spans the whole slot (header included). Returns `None` when
/// the slot holds no usable body or the cached bytes fail verification; the
/// resume path treats that as fatal.
pub fn load_from_slot(
    slot_media: &impl BootMedia,
    stage: CachedStage,
    descriptor: &BootstrapDescriptor,
    policy: &MemoryPolicy<'_>,
    codec: &dyn Codec,
) -> Option<VerifiedExecutable> {
    let mut header = [0u8; STAGE_CACHE_HEADER_LEN];
    if slot_media.read_at(0, &mut header).ok()? != STAGE_CACHE_HEADER_LEN {
        return None;
    }
    let header = valid_header(&header, stage)?;
    let stored = usize::try_from(header.stored_size.get()).ok()?;
    // The slot must hold exactly the body the authenticated descriptor names:
    // this is what makes a flash update while suspended fail closed.
    if header.stored_size.get() != descriptor.stored_size
        || header.loaded_size.get() != descriptor.loaded_size
    {
        return None;
    }
    let body = SubRegion::new(slot_media, STAGE_CACHE_HEADER_LEN, stored)?;
    // The cached body lives at slot offset zero; every other descriptor field
    // (digests, sizes, load address) still comes from the authenticated root.
    let mut cached = *descriptor;
    cached.offset = 0;
    // SAFETY: the caller supplies trusted slot geometry and the same memory
    // policy as the flash path: the destination window is exclusive writable
    // RAM, and reservations exclude live code, stack, heap and the slot.
    // Unmeasured: a resume restores the PCRs the cold boot extended.
    unsafe { load_bootstrap(&body, &cached, policy, codec, &Measurement::NONE) }.ok()
}

/// Load a cached data blob (such as `smm.bin`) from a validated slot into
/// `output`, re-authenticating its digests against `descriptor`.
pub fn load_into_slot(
    slot_media: &impl BootMedia,
    stage: CachedStage,
    descriptor: &BootstrapDescriptor,
    output: &mut [u8],
    codec: &dyn Codec,
) -> Option<usize> {
    let mut header = [0u8; STAGE_CACHE_HEADER_LEN];
    if slot_media.read_at(0, &mut header).ok()? != STAGE_CACHE_HEADER_LEN {
        return None;
    }
    let header = valid_header(&header, stage)?;
    let stored = usize::try_from(header.stored_size.get()).ok()?;
    if header.stored_size.get() != descriptor.stored_size
        || header.loaded_size.get() != descriptor.loaded_size
    {
        return None;
    }
    let body = SubRegion::new(slot_media, STAGE_CACHE_HEADER_LEN, stored)?;
    let mut cached = *descriptor;
    cached.offset = 0;
    cached.load_addr = 0;
    load_bootstrap_into(&body, &cached, output, codec, &Measurement::NONE).ok()?;
    usize::try_from(descriptor.loaded_size).ok()
}

#[cfg(test)]
#[path = "stage_cache_tests.rs"]
mod tests;
