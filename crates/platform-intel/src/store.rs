use crate::layout::IntelBootLayout;
use core::ptr::NonNull;
use fstart_core::layout::{Region, RegionKind};
use fstart_core::services::ServiceError;
use fstart_store::Store;

/// Body capacity of the DRAM firmware log in `fstart_store::tag::CONSOLE`.
pub(crate) const CONSOLE_LOG_CAPACITY: usize = 64 * 1024;

/// Platform-owned CAR storage for early bootblock console logging.
///
/// One-shot exclusive take, mirroring `TrainingWorkspace`. Only compiled into
/// bootblock binaries so later stages carry zero bytes of CAR log BSS.
#[cfg(feature = "bundle")]
pub(crate) struct CarLogWorkspace<const N: usize>(spin::mutex::SpinMutex<CarLog<N>>);

/// 8-byte aligned for `fstart_log::mem::init`.
#[cfg(feature = "bundle")]
#[repr(C, align(8))]
struct CarLog<const N: usize>([u8; N]);

#[cfg(feature = "bundle")]
impl<const N: usize> CarLogWorkspace<N> {
    pub(crate) const fn new() -> Self {
        Self(spin::mutex::SpinMutex::new(CarLog([0; N])))
    }

    /// The buffer, to the first caller only: the lock is taken for good.
    pub(crate) fn take(&'static self) -> Option<&'static mut [u8]> {
        Some(&mut spin::mutex::SpinMutexGuard::leak(self.0.try_lock()?).0)
    }
}

fn open_window(region: Region, create: bool) -> Result<Store, ServiceError> {
    let base = NonNull::new(region.base as *mut u8).ok_or(ServiceError::InvalidParam)?;
    let size = usize::try_from(region.size).map_err(|_| ServiceError::InvalidParam)?;
    // SAFETY: the window is platform-reserved DRAM, excluded from every stage
    // load window and from OS-visible RAM until the store is sealed.
    let store = unsafe {
        if create {
            Store::create(base, size)
        } else {
            Store::open(base, size)
        }
    };
    store.map_err(|_| {
        fstart_log::error!("store: no valid store at {:#x}", region.base);
        ServiceError::HardwareError
    })
}

pub(crate) fn bootblock(
    geometry: IntelBootLayout<'static>,
    ram_end: u64,
    resume: bool,
) -> Result<Store, ServiceError> {
    open_window(
        geometry.destination(RegionKind::FirmwareStore, ram_end)?,
        !resume,
    )
}

pub(crate) fn open(geometry: IntelBootLayout<'static>) -> Result<Store, ServiceError> {
    open_window(geometry.region(RegionKind::FirmwareStore)?, false)
}

/// Retain RO's choice across CAR teardown. An S3 wake may only resume the
/// same copy that populated the retained stage cache.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub(crate) fn save_region(
    store: &mut Store,
    region: &fstart_stage::slot::BootRegion,
    resume: bool,
) -> Result<(), ServiceError> {
    use fstart_store::tag::SLOT_HANDOFF;
    let Some(bytes) = region.encode() else {
        return if store.find(SLOT_HANDOFF).is_none() {
            Ok(())
        } else {
            Err(ServiceError::InvalidParam)
        };
    };
    let entry = if resume {
        store
            .find(SLOT_HANDOFF)
            .ok_or(ServiceError::NotInitialized)?
    } else {
        store
            .add(SLOT_HANDOFF, bytes.len(), 3)
            .map_err(|_| ServiceError::InvalidParam)?
    };
    // SAFETY: the boot CPU owns this store entry until CAR teardown.
    let record = unsafe { store.bytes_mut(&entry) }
        .get_mut(..bytes.len())
        .ok_or(ServiceError::InvalidParam)?;
    if resume {
        // The payload may have confirmed its trial before sleeping. Match
        // the signed root and selected extent, not the old trial flag.
        let previous = fstart_stage::slot::BootRegion::decode(record, &crate::boot::prolog()?)
            .ok_or(ServiceError::InvalidParam)?;
        if previous.ffs != region.ffs
            || previous.handoff().map(|h| h.root_digest) != region.handoff().map(|h| h.root_digest)
        {
            return Err(ServiceError::InvalidParam);
        }
    }
    record.copy_from_slice(&bytes);
    Ok(())
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub(crate) fn region(
    store: &Store,
    config: &fstart_core::prolog::PrologConfig,
) -> Result<fstart_stage::slot::BootRegion, ServiceError> {
    use fstart_stage::slot::{BootRegion, RECORD_SIZE};
    if config.slot_count.get() == 0 {
        return Ok(BootRegion::plain(fstart_core::description::Range::new(
            config.region_base.get(),
            config.region_size.get(),
        )));
    }
    let entry = store
        .find(fstart_store::tag::SLOT_HANDOFF)
        .ok_or(ServiceError::NotInitialized)?;
    // SAFETY: the bootblock wrote this entry, which no other service uses.
    let bytes = unsafe { store.bytes_mut(&entry) }
        .get(..RECORD_SIZE)
        .ok_or(ServiceError::InvalidParam)?;
    BootRegion::decode(bytes, config).ok_or(ServiceError::InvalidParam)
}

/// Move the boot timestamps from CAR into the store, reusing the entry a
/// resumed store already has. Timestamps are diagnostics: without room
/// they stay in CAR and are lost with it.
pub(crate) fn move_timestamps(store: &mut Store, capacity: usize) {
    let size = fstart_timestamp::table_size(capacity);
    let entry = store
        .find(fstart_store::tag::TIMESTAMPS)
        .filter(|entry| entry.len() >= size)
        .or_else(|| store.add(fstart_store::tag::TIMESTAMPS, size, 3).ok());
    if let Some(entry) = entry {
        // SAFETY: a store entry owned by the timestamp table from now on.
        unsafe { fstart_timestamp::move_to(store.address(&entry) as *mut u8, entry.len()) };
    }
}

pub(crate) fn attach_timestamps(store: &Store) {
    if let Some(entry) = store.find(fstart_store::tag::TIMESTAMPS) {
        // SAFETY: the store entry holds the bootblock's table.
        unsafe { fstart_timestamp::attach(store.address(&entry) as *mut u8, entry.len()) };
    }
}

/// Move the bootblock console log from CAR into the firmware store (or start
/// recording into DRAM for platforms without a CAR log buffer). On S3 resume,
/// reuse the existing store entry without growing the store.
pub(crate) fn move_console(store: &mut Store, capacity: usize, resume: bool) {
    let size = fstart_log::mem::buffer_size(capacity);
    if resume {
        if let Some(entry) = store.find(fstart_store::tag::CONSOLE) {
            // SAFETY: existing DRAM store entry owned by the memory console.
            unsafe { fstart_log::mem::append_to(store.address(&entry) as *mut u8, entry.len()) };
        }
        return;
    }
    let entry = store
        .find(fstart_store::tag::CONSOLE)
        .filter(|entry| entry.len() >= size)
        .or_else(|| store.add(fstart_store::tag::CONSOLE, size, 3).ok());
    if let Some(entry) = entry {
        // SAFETY: a store entry owned by the memory console from now on.
        unsafe { fstart_log::mem::move_to(store.address(&entry) as *mut u8, entry.len()) };
    }
}

pub(crate) fn attach_console(store: &Store) {
    if let Some(entry) = store.find(fstart_store::tag::CONSOLE) {
        // SAFETY: the store entry holds the bootblock's memory log.
        unsafe { fstart_log::mem::attach(store.address(&entry) as *mut u8, entry.len()) };
    }
}

/// Write the used store back from the cache. The bootblock writes DRAM
/// before CAR teardown, whose INVD would discard dirty lines.
pub(crate) fn write_back(store: &Store) {
    // SAFETY: the used store is mapped DRAM; CLFLUSH only writes it back.
    #[cfg(all(any(target_arch = "x86", target_arch = "x86_64"), target_os = "none"))]
    unsafe {
        core::arch::asm!("mfence", options(nostack, preserves_flags));
        for address in (store.base()..store.base() + store.used()).step_by(64) {
            fstart_arch::x86::flush_cache_line(address as *const u8);
        }
        core::arch::asm!("mfence", options(nostack, preserves_flags));
    }
}

/// Stop the store's growth and return the window above it to the OS.
/// Run once per normal boot, after the last entry is added.
#[cfg(feature = "bundle")]
pub(crate) fn seal(
    store: &mut Store,
    e820: &mut fstart_core::services::memory_detect::E820State,
    geometry: IntelBootLayout<'static>,
) -> Result<(), ServiceError> {
    use fstart_core::services::memory_detect::E820Kind;
    let window = geometry.region(RegionKind::FirmwareStore)?;
    let kept = store.limit(0x1000) as u64;
    e820.set_range_kind(
        window.base + kept,
        window.size.saturating_sub(kept),
        E820Kind::Ram,
    )?;
    fstart_log::info!(
        "store: {} of {} KiB used, {} KiB kept reserved",
        (store.used() >> 10) as u32,
        (window.size >> 10) as u32,
        (kept >> 10) as u32
    );
    Ok(())
}
