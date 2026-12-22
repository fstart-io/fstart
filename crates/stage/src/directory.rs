//! The authenticated FFS directory and the mainstage's load policy. Never
//! used in CAR/SPL. The directory's bytes are allocated once in DRAM,
//! authenticated before parsing, and never reread from media;
//! [`crate::ffs::MountedFfs`] owns them.
use crate::boot::{Codec, LoadError, MemoryPolicy, MemoryWindow, read_exact};
use crate::heap::{boxed::Box, vec::Vec};
use fstart_core::services::BootMedia;
use fstart_ffs::root::DirectoryRef;
use fstart_ffs::{DirectoryView, ReaderError};
use portable_atomic::{AtomicPtr, Ordering};

pub use crate::root::MAX_DIRECTORY_SIZE;
const MAX_WINDOWS: usize = 32;

#[cfg(test)]
#[path = "directory_tests.rs"]
mod tests;

pub struct VerifiedDirectory {
    bytes: Vec<u8>,
}

impl VerifiedDirectory {
    /// Read once, authenticate the exact owned bytes, then parse those bytes.
    /// The reference must originate in the verified predecessor's handoff or
    /// an authenticated root. This function cannot establish that provenance.
    pub fn open(
        media: &(impl BootMedia + ?Sized),
        reference: DirectoryRef,
    ) -> Result<Self, ReaderError> {
        reference
            .validate(media.size() as u64, MAX_DIRECTORY_SIZE)
            .map_err(|_| ReaderError::OutOfBounds)?;
        let size = usize::try_from(reference.size).map_err(|_| ReaderError::OutOfBounds)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(size)
            .map_err(|_| ReaderError::OutOfBounds)?;
        bytes.resize(size, 0);
        read_exact(media, reference.offset, &mut bytes).map_err(|_| ReaderError::OutOfBounds)?;
        reference
            .verify_bytes(&bytes)
            .map_err(|_| ReaderError::DigestMismatch)?;
        DirectoryView::parse(&bytes)?;
        Ok(Self { bytes })
    }

    pub fn view(&self) -> Result<DirectoryView<'_>, ReaderError> {
        DirectoryView::parse(&self.bytes)
    }
}

struct OwnedPolicy {
    writable: Vec<MemoryWindow>,
    reserved: Vec<MemoryWindow>,
    entry_alignment: u64,
    codec: &'static dyn Codec,
}
static POLICY: AtomicPtr<OwnedPolicy> = AtomicPtr::new(core::ptr::null_mut());

/// Held by every test that uses the process-wide load policy or the loaded
/// ledger ([`crate::loaded`]), which installing a policy resets, for its
/// whole setup and checks.
#[cfg(test)]
pub(crate) fn lock_load_state() -> std::sync::MutexGuard<'static, ()> {
    static LOAD_STATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOAD_STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Copy a platform memory policy into retained mainstage ownership, with the
/// codec directory-backed loads decompress with ([`crate::boot::Stored`]
/// links no decoder). Can be installed after memory discovery independently
/// of directory initialization.
/// Replacement retains prior allocations so readers cannot hold freed policy.
///
/// # Safety
/// The policy must satisfy `boot::load_bootstrap`'s physical mapping contract.
/// In particular reserve the complete running stage/stack, allocator arena,
/// handoff, temporary RAM arenas and tables, not only currently used bytes.
/// This is a platform assertion; authenticated directory destinations provide
/// no authority to write RAM. Invoke only after allocator initialization.
pub unsafe fn set_load_policy(
    policy: &MemoryPolicy<'_>,
    codec: &'static dyn Codec,
) -> Result<(), LoadError> {
    if policy.writable.len() > MAX_WINDOWS
        || policy.reserved.len() > MAX_WINDOWS
        || !policy.entry_alignment.is_power_of_two()
        || policy
            .writable
            .iter()
            .chain(policy.reserved)
            .any(|w| w.start.checked_add(w.size).is_none())
    {
        return Err(LoadError::MemoryPolicy);
    }
    let mut writable = Vec::new();
    let mut reserved = Vec::new();
    writable
        .try_reserve_exact(policy.writable.len())
        .map_err(|_| LoadError::MemoryPolicy)?;
    reserved
        .try_reserve_exact(policy.reserved.len())
        .map_err(|_| LoadError::MemoryPolicy)?;
    writable.extend_from_slice(policy.writable);
    reserved.extend_from_slice(policy.reserved);
    let owned = Box::new(OwnedPolicy {
        writable,
        reserved,
        entry_alignment: policy.entry_alignment,
        codec,
    });
    crate::loaded::initialize();
    POLICY.store(Box::into_raw(owned), Ordering::Release);
    Ok(())
}

/// Add `window` to the installed load policy, removing it from any reserved
/// range it cuts (keeping their parts outside it). Writable windows that
/// touch it merge with it, so a load may span the seam.
///
/// # Safety
/// As [`set_load_policy`]: `window` must be RAM the caller may hand to loads,
/// overlapping nothing that is still live.
pub unsafe fn grant_load_window(window: MemoryWindow) -> Result<(), LoadError> {
    let policy = load_policy().ok_or(LoadError::MemoryPolicy)?;
    let codec = codec().ok_or(LoadError::MemoryPolicy)?;
    let end = window
        .start
        .checked_add(window.size)
        .ok_or(LoadError::MemoryPolicy)?;
    let mut all = Vec::new();
    all.extend_from_slice(policy.writable);
    all.push(window);
    all.sort_unstable_by_key(|w| w.start);
    let mut writable: Vec<MemoryWindow> = Vec::new();
    for w in all {
        match writable.last_mut() {
            Some(last) if w.start <= last.start.saturating_add(last.size) => {
                let end = last
                    .start
                    .saturating_add(last.size)
                    .max(w.start.saturating_add(w.size));
                last.size = end - last.start;
            }
            _ => writable.push(w),
        }
    }
    let reserved: Vec<MemoryWindow> = policy
        .reserved
        .iter()
        .flat_map(|r| {
            let r_end = r.start.saturating_add(r.size);
            [
                (r.start, r_end.min(window.start)),
                (r.start.max(end), r_end),
            ]
        })
        .filter(|&(start, stop)| stop > start)
        .map(|(start, stop)| MemoryWindow {
            start,
            size: stop - start,
        })
        .collect();
    // SAFETY: the existing policy plus the caller's window contract.
    unsafe {
        set_load_policy(
            &MemoryPolicy {
                writable: &writable,
                reserved: &reserved,
                entry_alignment: policy.entry_alignment,
            },
            codec,
        )
    }
}

/// Take `window` out of the installed load policy: a load that overlaps it
/// fails. For memory the platform reserves after it installed the policy
/// (SMM data, error-injection pages), which loads must then avoid as the
/// memory map handed to the OS does.
pub fn reserve_load_window(window: MemoryWindow) -> Result<(), LoadError> {
    let policy = load_policy().ok_or(LoadError::MemoryPolicy)?;
    let codec = codec().ok_or(LoadError::MemoryPolicy)?;
    let mut reserved = Vec::new();
    reserved
        .try_reserve_exact(policy.reserved.len() + 1)
        .map_err(|_| LoadError::MemoryPolicy)?;
    reserved.extend_from_slice(policy.reserved);
    reserved.push(window);
    // SAFETY: the installed policy with one more reservation permits a
    // subset of what it permitted.
    unsafe {
        set_load_policy(
            &MemoryPolicy {
                writable: policy.writable,
                reserved: &reserved,
                entry_alignment: policy.entry_alignment,
            },
            codec,
        )
    }
}

/// Platform-published writable RAM windows before exclusions. This is a
/// read-only topology view, not permission to load: callers must still apply
/// the reserved ranges through the normal load policy.
pub fn writable_memory() -> Option<&'static [MemoryWindow]> {
    load_policy().map(|policy| policy.writable)
}

/// The codec the platform installed with the load policy.
pub(crate) fn codec() -> Option<&'static dyn Codec> {
    // SAFETY: immutable allocations remain owned for the entire stage lifetime.
    unsafe { POLICY.load(Ordering::Acquire).as_ref() }.map(|owned| owned.codec)
}

pub(crate) fn load_policy() -> Option<MemoryPolicy<'static>> {
    // SAFETY: immutable allocations remain owned for the entire stage lifetime.
    let owned = unsafe { POLICY.load(Ordering::Acquire).as_ref() }?;
    Some(MemoryPolicy {
        writable: &owned.writable,
        reserved: &owned.reserved,
        entry_alignment: owned.entry_alignment,
    })
}
