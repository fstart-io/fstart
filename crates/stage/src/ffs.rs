//! Stage-mounted FFS (boot medium + authenticated directory).
use crate::boot::Measurement;
use crate::directory::VerifiedDirectory;
use crate::heap::boxed::Box;
use fstart_core::ffs::FileType;
use fstart_core::services::{BootMedia, FirmwareImage, MemoryMapped, ServiceError, ffs_context};
use fstart_ffs::root::DirectoryRef;
use fstart_ffs::{DirectoryView, ReaderError};
use portable_atomic::{AtomicPtr, Ordering};

pub struct MountedFfs {
    media: Box<dyn BootMedia>,
    directory: VerifiedDirectory,
}

static MOUNTED: AtomicPtr<MountedFfs> = AtomicPtr::new(core::ptr::null_mut());

#[must_use]
pub fn mounted() -> Option<&'static MountedFfs> {
    // SAFETY: a published mount is never freed or mutated.
    unsafe { MOUNTED.load(Ordering::Acquire).as_ref() }
}

/// Mount the FFS image that starts at offset 0 of `media`, authenticating its
/// boot root against this stage's trust block.
pub fn mount(media: impl BootMedia + 'static) -> Result<(), ServiceError> {
    let media: Box<dyn BootMedia> = Box::new(media);
    check_image(&*media)?;
    let root =
        crate::root::authenticate_boot_root(crate::locator_bytes(), &*media).map_err(|e| {
            use fstart_ffs::root::RootError as R;
            let why = match e {
                R::InvalidFormat => "invalid format",
                R::UnsupportedVersion => "unsupported version",
                R::OutOfBounds => "out of bounds",
                R::PolicyRejected => "policy rejected",
                R::SignatureInvalid => "signature invalid",
                R::UnsupportedAlgorithm => "unsupported algorithm",
                R::DigestMismatch => "digest mismatch",
            };
            fstart_log::error!("ffs: boot root rejected: {}", why);
            ServiceError::NotInitialized
        })?;
    fstart_log::info!("boot profile: development integrity; rollback not enforced");
    publish(media, *root.directory())
}

/// [`mount`] the image the CPU maps at `base..base + size`.
///
/// # Safety
/// The range must stay mapped and readable for the rest of the stage.
pub unsafe fn mount_mapped(base: u64, size: u64) -> Result<(), ServiceError> {
    if base == 0 {
        return Err(ServiceError::InvalidParam);
    }
    // SAFETY: the caller's contract.
    mount(unsafe { MemoryMapped::from_image(FirmwareImage::single_window(base, size)) }?)
}

/// Mount the FFS image on `media` whose directory a predecessor stage has
/// authenticated. Checks the directory against `reference`, not a signature,
/// so later stages do not link the signature verifier.
///
/// # Safety
/// `reference` must come through a protected execution and handoff chain.
pub unsafe fn mount_trusted(
    media: impl BootMedia + 'static,
    reference: DirectoryRef,
) -> Result<(), ServiceError> {
    let media: Box<dyn BootMedia> = Box::new(media);
    check_image(&*media)?;
    publish(media, reference)
}

fn check_image(media: &dyn BootMedia) -> Result<(), ServiceError> {
    if mounted().is_some() {
        fstart_log::error!("ffs: already mounted");
        return Err(ServiceError::InvalidParam);
    }
    let size = media.size();
    if crate::locator_bytes().is_empty() {
        return Err(ServiceError::NotInitialized);
    }
    let locator = crate::anchor::media_locator().ok_or(ServiceError::InvalidParam)?;
    if locator.image_offset != 0 || !locator.validate(size as u64) {
        return Err(ServiceError::InvalidParam);
    }
    match media.map(0, size) {
        Some(image) => {
            fstart_log::info!("mounting memory-mapped FFS at {:#x}", image.as_ptr() as u64)
        }
        None => fstart_log::info!("mounting FFS: {:#x} bytes", size),
    }
    Ok(())
}

fn publish(media: Box<dyn BootMedia>, reference: DirectoryRef) -> Result<(), ServiceError> {
    let directory = VerifiedDirectory::open(&*media, reference).map_err(|_| {
        fstart_log::error!("ffs: directory rejected");
        ServiceError::NotInitialized
    })?;
    let mount = Box::into_raw(Box::new(MountedFfs { media, directory }));
    if MOUNTED
        .compare_exchange(
            core::ptr::null_mut(),
            mount,
            Ordering::Release,
            Ordering::Relaxed,
        )
        .is_err()
    {
        // SAFETY: publication failed, so this allocation is still ours alone.
        drop(unsafe { Box::from_raw(mount) });
        return Err(ServiceError::InvalidParam);
    }
    ffs_context::install_verified_asset_reader(|name| mounted()?.read_asset(name));
    Ok(())
}

impl MountedFfs {
    #[must_use]
    pub fn media(&self) -> &dyn BootMedia {
        &*self.media
    }

    pub(crate) fn directory(&self) -> Result<DirectoryView<'_>, ReaderError> {
        self.directory.view()
    }

    /// Load the file of `file_type` to its packaged address, verify it and
    /// measure its stored bytes as `measurement`. Returns its entry point.
    #[must_use]
    pub fn load_file(&self, file_type: FileType, measurement: &Measurement<'_>) -> Option<u64> {
        let file = self.directory().ok()?.find_file_by_type(file_type).ok()?;
        crate::ffs_helpers::load_file_segments(self.media(), &file, measurement)
    }

    /// Whether the directory has a raw region with exactly these properties.
    /// Cross-checks a linked writable reservation; never supplies its bounds.
    #[must_use]
    pub fn has_raw_region(&self, name: &str, offset: u32, size: u32, fill: u8) -> bool {
        self.directory()
            .and_then(|view| view.raw_region(name))
            .ok()
            .flatten()
            == Some((offset, size, fill))
    }
}
