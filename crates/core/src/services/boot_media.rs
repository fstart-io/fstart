//! Unified boot-media read abstraction for firmware storage.

use crate::TempRamBuffer;

use super::{BlockDevice, FirmwareImage, ServiceError};

pub struct TempRamArena {
    base: *mut u8,
    size: usize,
    used: usize,
}

impl TempRamArena {
    /// # Safety
    ///
    /// `buffer.base..buffer.base + buffer.size` must be valid writable RAM for
    /// the lifetime of this arena.
    pub unsafe fn new(buffer: TempRamBuffer) -> Result<Self, ServiceError> {
        let base = usize::try_from(buffer.base).map_err(|_| ServiceError::InvalidParam)?;
        let size = usize::try_from(buffer.size).map_err(|_| ServiceError::InvalidParam)?;
        if size != 0 && base == 0 {
            return Err(ServiceError::InvalidParam);
        }
        base.checked_add(size).ok_or(ServiceError::InvalidParam)?;
        Ok(Self {
            base: base as *mut u8,
            size,
            used: 0,
        })
    }

    pub fn reset(&mut self) {
        self.used = 0;
    }

    pub fn alloc(&mut self, len: usize, align: usize) -> Option<&mut [u8]> {
        let align = align.max(1);
        if !align.is_power_of_two() {
            return None;
        }
        let base = self.base as usize;
        let raw_start = base.checked_add(self.used)?;
        let aligned_start = raw_start.checked_add(align - 1)? & !(align - 1);
        let start = aligned_start.checked_sub(base)?;
        let end = start.checked_add(len)?;
        if end > self.size {
            return None;
        }
        self.used = end;
        // SAFETY: new() establishes the writable RAM arena, and bounds checks
        // above ensure this allocation lies inside it. The bump cursor prevents
        // overlapping live allocations until reset().
        Some(unsafe { core::slice::from_raw_parts_mut(aligned_start as *mut u8, len) })
    }

    pub const fn capacity(&self) -> usize {
        self.size
    }

    pub const fn used(&self) -> usize {
        self.used
    }
}

// SAFETY: TempRamArena is just a scalar descriptor for a caller-owned scratch
// RAM range. Firmware execution is single-threaded in current use; sharing the
// descriptor does not add aliasing beyond unsafe construction/alloc contracts.
unsafe impl Send for TempRamArena {}
unsafe impl Sync for TempRamArena {}

pub fn read_to_temp<'a>(
    media: &(impl BootMedia + ?Sized),
    offset: usize,
    len: usize,
    arena: &'a mut TempRamArena,
) -> Result<&'a [u8], ServiceError> {
    let buf = arena.alloc(len, 8).ok_or(ServiceError::InvalidParam)?;
    let read = media.read_at(offset, buf)?;
    if read != len {
        return Err(ServiceError::InvalidParam);
    }
    Ok(buf)
}

pub trait BootMedia: Send + Sync {
    fn read_at(&self, offset: usize, buf: &mut [u8]) -> Result<usize, ServiceError>;

    fn size(&self) -> usize;

    /// Returns a contiguous memory-mapped view of `offset..offset + len`, or
    /// `None` for block media, cross-window ranges, or mappings at address 0.
    fn map(&self, offset: usize, len: usize) -> Option<&[u8]> {
        let _ = (offset, len);
        None
    }

    /// True if any memory-mapped backing window overlaps `start..start + size`.
    fn overlaps_range(&self, start: u64, size: u64) -> bool {
        let _ = (start, size);
        false
    }
}

#[derive(Clone, Copy)]
pub struct SliceMedia<'a>(&'a [u8]);

impl<'a> SliceMedia<'a> {
    pub const fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }
}

impl BootMedia for SliceMedia<'_> {
    #[inline]
    fn read_at(&self, offset: usize, buf: &mut [u8]) -> Result<usize, ServiceError> {
        let end = offset
            .checked_add(buf.len())
            .ok_or(ServiceError::InvalidParam)?;
        let src = self.0.get(offset..end).ok_or(ServiceError::InvalidParam)?;
        buf.copy_from_slice(src);
        Ok(buf.len())
    }

    #[inline]
    fn size(&self) -> usize {
        self.0.len()
    }

    #[inline]
    fn map(&self, offset: usize, len: usize) -> Option<&[u8]> {
        let end = offset.checked_add(len)?;
        self.0.get(offset..end)
    }

    #[inline]
    fn overlaps_range(&self, start: u64, size: u64) -> bool {
        if size == 0 || self.0.is_empty() {
            return false;
        }
        let media_start = self.0.as_ptr() as u64;
        let Some(media_end) = media_start.checked_add(self.0.len() as u64) else {
            return true;
        };
        let Some(end) = start.checked_add(size) else {
            return true;
        };
        start < media_end && media_start < end
    }
}

/// Launder a raw address through a volatile stack read so the compiler cannot
/// constant-fold `0` into a null pointer on AArch64 (where flash starts at 0).
#[inline(always)]
#[expect(
    clippy::disallowed_methods,
    reason = "hides a value from the optimizer; no memory access"
)]
fn launder_addr(addr: u64) -> *const u8 {
    // SAFETY: a u64 on the stack is always readable.
    let raw: u64 = unsafe { core::ptr::read_volatile(&addr) };
    raw as *const u8
}

pub struct MemoryMapped {
    image: FirmwareImage,
}

impl MemoryMapped {
    /// # Safety
    ///
    /// Every active window in `image` must point to a valid, readable CPU
    /// memory region that remains mapped for the lifetime of this value.
    pub unsafe fn from_image(image: FirmwareImage) -> Result<Self, ServiceError> {
        image.validate()?;
        if usize::try_from(image.size).is_err() {
            return Err(ServiceError::InvalidParam);
        }
        Ok(Self { image })
    }

    /// # Safety
    ///
    /// The address range `base_addr..base_addr + size` must be a valid,
    /// readable memory region that remains mapped for the lifetime of this
    /// value.
    #[inline(always)]
    pub unsafe fn from_raw_addr(base_addr: u64, size: usize) -> Self {
        Self {
            image: FirmwareImage::single_window(base_addr, size as u64),
        }
    }

    pub const fn image(&self) -> &FirmwareImage {
        &self.image
    }
}

impl BootMedia for MemoryMapped {
    #[inline(always)]
    fn read_at(&self, offset: usize, buf: &mut [u8]) -> Result<usize, ServiceError> {
        if offset
            .checked_add(buf.len())
            .is_none_or(|end| end as u64 > self.image.size)
        {
            return Err(ServiceError::InvalidParam);
        }
        // Use `copy` (memmove) rather than `copy_nonoverlapping` because on
        // non-XIP platforms the image may reside in RAM near load targets.
        let mut copied = 0usize;
        while copied < buf.len() {
            let flash_offset = (offset + copied) as u64;
            let remaining = (buf.len() - copied) as u64;
            let (cpu_addr, chunk_len) = self
                .image
                .contiguous_chunk(flash_offset, remaining)
                .ok_or(ServiceError::InvalidParam)?;
            let chunk_len = chunk_len as usize;
            let src = launder_addr(cpu_addr);
            // SAFETY: caller of `from_image`/`from_raw_addr` guaranteed every
            // active window is readable for the lifetime of `self`.
            unsafe {
                core::ptr::copy(src, buf.as_mut_ptr().add(copied), chunk_len);
            }
            copied += chunk_len;
        }
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        Ok(buf.len())
    }

    #[inline(always)]
    fn size(&self) -> usize {
        self.image.size as usize
    }

    #[inline(always)]
    fn map(&self, offset: usize, len: usize) -> Option<&[u8]> {
        if len == 0 {
            return (offset as u64 <= self.image.size).then_some(&[]);
        }
        let cpu_addr = self.image.translate_range(offset as u64, len as u64)?;
        if cpu_addr == 0 {
            return None;
        }
        let ptr = launder_addr(cpu_addr);
        // SAFETY: `translate_range` confirmed `offset..offset + len` sits in
        // one active window, and `cpu_addr != 0`.
        Some(unsafe { core::slice::from_raw_parts(ptr, len) })
    }

    #[inline(always)]
    fn overlaps_range(&self, start: u64, size: u64) -> bool {
        self.image.overlaps_cpu_range(start, size)
    }
}

pub struct BlockDeviceMedia<'a, B: BlockDevice> {
    device: &'a B,
    base_offset: u64,
    media_size: usize,
}

impl<'a, B: BlockDevice> BlockDeviceMedia<'a, B> {
    pub fn new(device: &'a B, base_offset: u64, size: usize) -> Option<Self> {
        let end = base_offset.checked_add(size as u64)?;
        (end <= device.size()).then_some(Self {
            device,
            base_offset,
            media_size: size,
        })
    }
}

impl<B: BlockDevice> BootMedia for BlockDeviceMedia<'_, B> {
    fn read_at(&self, offset: usize, buf: &mut [u8]) -> Result<usize, ServiceError> {
        if offset
            .checked_add(buf.len())
            .is_none_or(|end| end > self.media_size)
        {
            return Err(ServiceError::InvalidParam);
        }
        self.device.read(self.base_offset + offset as u64, buf)
    }

    fn size(&self) -> usize {
        self.media_size
    }
}

pub struct SubRegion<'a, M: BootMedia> {
    parent: &'a M,
    offset: usize,
    region_size: usize,
}

impl<'a, M: BootMedia> SubRegion<'a, M> {
    pub fn new(parent: &'a M, offset: usize, size: usize) -> Option<Self> {
        if offset
            .checked_add(size)
            .is_none_or(|end| end > parent.size())
        {
            return None;
        }
        Some(Self {
            parent,
            offset,
            region_size: size,
        })
    }
}

impl<M: BootMedia> BootMedia for SubRegion<'_, M> {
    fn read_at(&self, offset: usize, buf: &mut [u8]) -> Result<usize, ServiceError> {
        if offset
            .checked_add(buf.len())
            .is_none_or(|end| end > self.region_size)
        {
            return Err(ServiceError::InvalidParam);
        }
        self.parent.read_at(self.offset + offset, buf)
    }

    fn size(&self) -> usize {
        self.region_size
    }

    fn map(&self, offset: usize, len: usize) -> Option<&[u8]> {
        let end = offset.checked_add(len)?;
        if end > self.region_size {
            return None;
        }
        self.parent.map(self.offset + offset, len)
    }

    fn overlaps_range(&self, start: u64, size: u64) -> bool {
        self.parent.overlaps_range(start, size)
    }
}
