//! Directory-backed loading. Unsupported multi-segment files fail before writes.
use crate::boot::MemoryPolicy;
use crate::boot::{Event, Measurement, load_bootstrap, read_exact};
use crate::ffs::{MountedFfs, mounted};
use crate::heap::vec::Vec;
use fstart_core::ffs::{Compression, FileType, SegmentKind};
use fstart_core::services::BootMedia;
#[cfg(feature = "fit")]
use fstart_core::services::TempRamArena;
use fstart_crypto::digest::hash_sha256;
use fstart_ffs::root::{BootstrapDescriptor, BootstrapRole};
use fstart_ffs::{DirectoryView, FileView};

fn descriptor(file: &FileView<'_>) -> Option<BootstrapDescriptor> {
    let [segment] = file.segments() else {
        return None;
    };
    if segment.kind().ok()? == SegmentKind::Bss {
        return None;
    }
    let offset = u64::from(file.region_offset())
        .checked_add(u64::from(file.entry_offset()))?
        .checked_add(u64::from(segment.offset()))?;
    let loaded_size = u64::from(segment.initialized_size());
    let stored_size = u64::from(segment.stored_size());
    let compression = segment.compression().ok()?;
    Some(BootstrapDescriptor {
        role: BootstrapRole::Mainstage,
        compression,
        offset,
        stored_size,
        loaded_size,
        load_addr: segment.load_addr(),
        entry_offset: 0,
        scratch_size: if compression != Compression::None {
            fstart_ffs::root::workspace(compression, loaded_size, stored_size)?
        } else {
            0
        },
        stored_digest: segment.stored_digest(),
        loaded_digest: segment.loaded_digest(),
    })
}

/// Load `file` through the loading chain, measured as `measurement` with
/// the file's flash address as the event base and, unless the measurement
/// names it, the file's name as its description.
pub(crate) fn load_file_segments(
    media: &dyn BootMedia,
    file: &FileView<'_>,
    measurement: &Measurement<'_>,
) -> Option<u64> {
    let mut descriptor = descriptor(file)?;
    let name = file.name().ok()?;
    let measurement = Measurement {
        event: Event {
            base: usize::try_from(descriptor.offset)
                .ok()
                .zip(usize::try_from(descriptor.stored_size).ok())
                .and_then(|(offset, len)| media.map(offset, len))
                .map_or(descriptor.offset, |mapped| mapped.as_ptr() as u64),
            description: if measurement.event.description.is_empty() {
                name
            } else {
                measurement.event.description
            },
            ..measurement.event
        },
        ..*measurement
    };
    let [segment] = file.segments() else {
        return None;
    };
    let is_fdt = file.file_type().ok()? == FileType::Fdt;
    let fdt_window = if is_fdt {
        if segment.kind().ok()? == SegmentKind::Code || segment.flags().execute {
            return None;
        }
        Some(crate::fdt_workspace::destination()?)
    } else {
        None
    };
    let fdt_writable = [fdt_window.unwrap_or(crate::boot::MemoryWindow { start: 0, size: 0 })];
    let policy = if let Some(window) = fdt_window {
        descriptor.load_addr = window.start;
        // Dedicated FDT data may be relocated from its packaged address. The
        // registered workspace is already checked against the trusted policy.
        MemoryPolicy {
            writable: &fdt_writable,
            reserved: &[],
            entry_alignment: 1,
        }
    } else {
        crate::directory::load_policy()?
    };
    // Preflight the entire live footprint, including BSS and separate compressed
    // scratch, before performing the first write or read into the destination.
    let footprint = crate::boot::bootstrap_footprint(&descriptor)
        .ok()?
        .max(u64::from(segment.loaded_size()));
    crate::boot::place(media, &policy, descriptor.load_addr, footprint).ok()?;
    if descriptor.offset.checked_add(descriptor.stored_size)? > media.size() as u64 {
        return None;
    }
    let pending = if let Some(window) = fdt_window {
        crate::loaded::begin_fdt(window)
    } else {
        crate::loaded::begin(
            &[crate::boot::MemoryWindow {
                start: descriptor.load_addr,
                size: footprint,
            }],
            &[crate::boot::MemoryWindow {
                start: descriptor.load_addr,
                size: u64::from(segment.loaded_size()),
            }],
        )
    }
    .ok()?;
    // SAFETY: set_load_policy's platform contract supplies exclusive mappings.
    let codec = crate::directory::codec()?;
    let verified =
        unsafe { load_bootstrap(media, &descriptor, &policy, codec, &measurement) }.ok()?;
    let tail = u64::from(segment.loaded_size()).checked_sub(descriptor.loaded_size)?;
    if tail != 0 {
        // SAFETY: full initialized+BSS footprint was checked above; scratch is
        // no longer borrowed after load_bootstrap, and may be overwritten.
        unsafe {
            core::ptr::write_bytes(
                (descriptor.load_addr + descriptor.loaded_size) as *mut u8,
                0,
                tail as usize,
            );
        }
    }
    if !is_fdt {
        pending.commit();
    }
    Some(verified.entry())
}

fn stored_file(directory: DirectoryView<'_>, file_type: FileType) -> Option<BootstrapDescriptor> {
    let file = directory.find_file_by_type(file_type).ok()?;
    let descriptor = descriptor(&file)?;
    // Parser consumers receive stored bytes only, not an implicitly compressed
    // or partially selected segment. A container is a single uncompressed file.
    if descriptor.compression != Compression::None {
        return None;
    }
    Some(descriptor)
}

/// Return authenticated owned data, never a view into mutable boot media.
/// The allocation is retained for stage lifetime to preserve the legacy slice
/// API. Callers with a temporary arena should prefer the scratch variant.
#[cfg(feature = "fit")]
fn find_ffs_file_data(ffs: &MountedFfs, file_type: FileType) -> Option<&[u8]> {
    let media = ffs.media();
    let descriptor = stored_file(ffs.directory().ok()?, file_type)?;
    let size = usize::try_from(descriptor.stored_size).ok()?;
    if descriptor.offset.checked_add(descriptor.stored_size)? > media.size() as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).ok()?;
    bytes.resize(size, 0);
    read_exact(media, descriptor.offset, &mut bytes).ok()?;
    if hash_sha256(&bytes) != descriptor.stored_digest {
        return None;
    }
    Some(bytes.leak())
}

/// The verified `cpu_microcode_blob.bin` of the mounted FFS, copied to RAM.
///
/// MP init hands every CPU the same blob. Each CPU parses it and gives the
/// selected patch to its update MSR, so they read a copy authenticated
/// against its FFS digest instead of flash: a flash read glitch would
/// otherwise break the parse, and reading uncached flash is slow. The copy is
/// 16-byte aligned, as both Intel's `IA32_BIOS_UPDT_TRIG` and AMD's patch
/// loader require, and lives for the stage. `None` when no FFS is mounted or
/// it has no blob.
#[must_use]
pub fn microcode_blob() -> Option<&'static [u8]> {
    use crate::heap::alloc::{Layout, alloc_zeroed, dealloc};

    let ffs = mounted()?;
    let media = ffs.media();
    let descriptor = stored_file(ffs.directory().ok()?, FileType::CpuMicrocode)?;
    let size = usize::try_from(descriptor.stored_size)
        .ok()
        .filter(|&n| n != 0)?;
    if descriptor.offset.checked_add(descriptor.stored_size)? > media.size() as u64 {
        return None;
    }
    let layout = Layout::from_size_align(size, 16).ok()?;
    // SAFETY: nonzero size; zeroed before creating `&mut [u8]`; freed below on
    // any read or digest failure.
    let ptr = unsafe { alloc_zeroed(layout) };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: fresh exclusive zero-initialized allocation of `size` bytes.
    let buf = unsafe { core::slice::from_raw_parts_mut(ptr, size) };
    if read_exact(media, descriptor.offset, buf).is_err()
        || hash_sha256(buf) != descriptor.stored_digest
    {
        // SAFETY: `ptr` came from `alloc(layout)` above and is not aliased.
        unsafe { dealloc(ptr, layout) };
        return None;
    }
    Some(buf)
}

/// Authenticate the exact stable scratch bytes before returning them to parsers
/// on both block and mmap media. `map()` never grants media immutability.
#[cfg(feature = "fit")]
pub(crate) fn find_ffs_file_data_with_scratch<'a>(
    ffs: &'a MountedFfs,
    file_type: FileType,
    scratch: Option<&'a mut TempRamArena>,
) -> Option<&'a [u8]> {
    let Some(scratch) = scratch else {
        return find_ffs_file_data(ffs, file_type);
    };
    let media = ffs.media();
    let descriptor = stored_file(ffs.directory().ok()?, file_type)?;
    descriptor.validate(media.size() as u64).ok()?;
    let bytes = fstart_core::services::boot_media::read_to_temp(
        media,
        usize::try_from(descriptor.offset).ok()?,
        usize::try_from(descriptor.stored_size).ok()?,
        scratch,
    )
    .ok()?;
    if hash_sha256(bytes) != descriptor.stored_digest {
        return None;
    }
    Some(bytes)
}

/// Whether the mounted FFS contains a `FileType::Data` asset named `name`.
#[must_use]
pub fn has_ffs_asset(name: &str) -> bool {
    let Some(Ok(directory)) = mounted().map(MountedFfs::directory) else {
        return false;
    };
    directory
        .find_file_by_name(name)
        .ok()
        .and_then(|file| file.file_type().ok())
        == Some(FileType::Data)
}

/// Authenticated media view, descriptor, and codec for a `FileType::Data`
/// asset in the mounted FFS, for callers that also maintain an S3 cache slot.
#[must_use]
pub fn ffs_asset_descriptor(
    name: &str,
) -> Option<(
    &'static dyn BootMedia,
    BootstrapDescriptor,
    &'static dyn fstart_load::Codec,
)> {
    let ffs = mounted()?;
    let directory = ffs.directory().ok()?;
    let file = directory.find_file_by_name(name).ok()?;
    if file.file_type().ok()? != FileType::Data {
        return None;
    }
    let mut desc = descriptor(&file)?;
    desc.load_addr = 0;
    let codec = crate::directory::codec()?;
    Some((ffs.media(), desc, codec))
}

/// The bytes of the uncompressed `FileType::Data` asset `name` where they are
/// in memory-mapped boot media, checked against their authenticated digest:
/// code that must run in place. Nothing keeps the media from changing after
/// the check.
#[must_use]
pub fn ffs_asset_in_place(name: &str) -> Option<&'static [u8]> {
    let (media, descriptor, _) = ffs_asset_descriptor(name)?;
    if descriptor.compression != Compression::None {
        return None;
    }
    let bytes = media.map(
        usize::try_from(descriptor.offset).ok()?,
        usize::try_from(descriptor.stored_size).ok()?,
    )?;
    (hash_sha256(bytes) == descriptor.stored_digest).then_some(bytes)
}

impl MountedFfs {
    /// Named driver assets are allocated once per request and retained immutably.
    /// This path ignores signed load addresses: it owns its heap destination.
    pub(crate) fn read_asset(&self, name: &str) -> Option<&'static [u8]> {
        let directory = self.directory().ok()?;
        let file = directory.find_file_by_name(name).ok()?;
        if file.file_type().ok()? != FileType::Data {
            return None;
        }
        let mut descriptor = descriptor(&file)?;
        descriptor.load_addr = 0;
        let footprint =
            usize::try_from(crate::boot::bootstrap_footprint(&descriptor).ok()?).ok()?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(footprint).ok()?;
        bytes.resize(footprint, 0);
        crate::boot::load_bootstrap_into(
            self.media(),
            &descriptor,
            &mut bytes,
            crate::directory::codec()?,
            &Measurement::NONE,
        )
        .ok()?;
        bytes.truncate(usize::try_from(descriptor.loaded_size).ok()?);
        // Retain the authenticated allocation without an unnecessary shrink/copy.
        Some(bytes.leak())
    }
}
