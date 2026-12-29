//! S3 stage cache slot format.

use fstart_core::services::BootMedia;
use fstart_core::services::boot_media::SubRegion;

use fstart_ffs::root::BootstrapDescriptor;
use zerocopy::byteorder::{LE, U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

use fstart_load::{
    Codec, Measurement, MemoryPolicy, VerifiedExecutable, load_bootstrap, load_bootstrap_into,
};

pub const STAGE_CACHE_MAGIC: u32 = u32::from_le_bytes(*b"FSCC");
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

pub const STAGE_CACHE_HEADER_LEN: usize = core::mem::size_of::<CacheHeader>();

const _: () = assert!(STAGE_CACHE_HEADER_LEN == 32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CachedStage {
    Postcar,
    Mainstage,
    Smm,
}

impl CachedStage {
    pub const fn tag(self) -> fstart_store::Tag {
        match self {
            Self::Postcar => fstart_store::tag::STAGE_CACHE_POSTCAR,
            Self::Mainstage => fstart_store::tag::STAGE_CACHE_RAMSTAGE,
            Self::Smm => fstart_store::tag::STAGE_CACHE_SMM,
        }
    }

    pub const fn role_byte(self) -> u8 {
        match self {
            Self::Postcar => 1,
            Self::Mainstage => 2,
            Self::Smm => 3,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Postcar => "postcar",
            Self::Mainstage => "ramstage",
            Self::Smm => "smm",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheError {
    SlotTooSmall,
    Media,
}

fn valid_header(bytes: &[u8], stage: CachedStage) -> Option<CacheHeader> {
    let (header, _) = CacheHeader::read_from_prefix(bytes).ok()?;
    (header.magic.get() == STAGE_CACHE_MAGIC
        && header.version.get() == STAGE_CACHE_VERSION
        && header.role == stage.role_byte()
        && header.reserved == [0; 7]
        && header.stored_size.get() != 0)
        .then_some(header)
}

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
    if header.stored_size.get() != descriptor.stored_size
        || header.loaded_size.get() != descriptor.loaded_size
    {
        return None;
    }
    let body = SubRegion::new(slot_media, STAGE_CACHE_HEADER_LEN, stored)?;
    let mut cached = *descriptor;
    cached.offset = 0;
    // SAFETY: the caller supplies trusted slot geometry and the same memory
    // policy as the flash path: the destination window is exclusive writable
    // RAM, and reservations exclude live code, stack, heap and the slot.
    // Unmeasured: a resume restores the PCRs the cold boot extended.
    unsafe { load_bootstrap(&body, &cached, policy, codec, &Measurement::NONE) }.ok()
}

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
