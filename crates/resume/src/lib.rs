//! S3 resume stage cache.

#![no_std]

pub mod stage_cache;

use fstart_core::services::BootMedia;
use fstart_core::services::boot_media::MemoryMapped;
use fstart_ffs::root::BootstrapDescriptor;
use fstart_load::{Codec, Measurement, MemoryPolicy, VerifiedExecutable};
use fstart_store::Store;
use stage_cache::{CachedStage, STAGE_CACHE_HEADER_LEN};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ufmt::derive::uDebug)]
pub enum Error {
    Load(fstart_load::LoadError),
    NotCached,
}

fn entry_media(store: &Store, entry: &fstart_store::Entry) -> MemoryMapped {
    // SAFETY: the entry lies in the store, which stays mapped and reserved;
    // only shared reads of it exist while this view lives.
    unsafe { MemoryMapped::from_raw_addr(store.address(entry) as u64, entry.len()) }
}

/// # Safety
/// As [`fstart_load::load_bootstrap`]: `policy` describes exclusive writable
/// RAM, and its reservations exclude live code, stack, heap and the store.
#[expect(
    clippy::too_many_arguments,
    reason = "the loader's, plus the store and the path"
)]
pub unsafe fn load_stage(
    media: &(impl BootMedia + ?Sized),
    stage: CachedStage,
    descriptor: &BootstrapDescriptor,
    policy: &MemoryPolicy<'_>,
    store: &mut Store,
    resume: bool,
    codec: &dyn Codec,
    measurement: &Measurement<'_>,
) -> Result<VerifiedExecutable, Error> {
    if resume {
        let verified = store.find(stage.tag()).and_then(|entry| {
            stage_cache::load_from_slot(
                &entry_media(store, &entry),
                stage,
                descriptor,
                policy,
                codec,
            )
        });
        return match verified {
            Some(verified) => {
                fstart_log::info!("stage cache: {} loaded from store", stage.name());
                Ok(verified)
            }
            None => {
                fstart_log::error!("stage cache: no valid {} entry on resume", stage.name());
                Err(Error::NotCached)
            }
        };
    }

    // SAFETY: the caller's mapping contract.
    let verified =
        unsafe { fstart_load::load_bootstrap(media, descriptor, policy, codec, measurement) }
            .map_err(Error::Load)?;
    fstart_timestamp::add(fstart_timestamp::id::STORE_STAGE_CACHE);
    // Copy the stored bytes the loader just verified in RAM rather than
    // reading the flash a second time.
    let input = fstart_load::stored_input(descriptor).map_err(Error::Load)?;
    let stored =
        usize::try_from(input.size).map_err(|_| Error::Load(fstart_load::LoadError::Bounds))?;
    // SAFETY: the loader filled this part of the exclusive destination window
    // and nothing runs from it before entry.
    let input = unsafe { MemoryMapped::from_raw_addr(input.start, stored) };
    let in_ram = BootstrapDescriptor {
        offset: 0,
        ..*descriptor
    };
    let cached = store
        .add(stage.tag(), STAGE_CACHE_HEADER_LEN + stored, 3)
        .ok()
        .and_then(|entry| {
            // SAFETY: a fresh entry nothing else references.
            let slot = unsafe { store.bytes_mut(&entry) };
            stage_cache::store(slot, stage, &input, &in_ram).ok()
        });
    match cached {
        Some(()) => fstart_log::info!("stage cache: {} stored", stage.name()),
        None => fstart_log::error!(
            "stage cache: cannot store {} bytes of {}; S3 withheld",
            stored as u32,
            stage.name()
        ),
    }
    Ok(verified)
}

pub fn blob_footprint(descriptor: &BootstrapDescriptor) -> Result<usize, Error> {
    let footprint = fstart_load::bootstrap_footprint(descriptor).map_err(Error::Load)?;
    usize::try_from(footprint).map_err(|_| Error::Load(fstart_load::LoadError::Bounds))
}

#[expect(
    clippy::too_many_arguments,
    reason = "the loader's, plus the store and the path"
)]
pub fn load_blob(
    media: &(impl BootMedia + ?Sized),
    stage: CachedStage,
    descriptor: &BootstrapDescriptor,
    output: &mut [u8],
    store: &mut Store,
    resume: bool,
    codec: &dyn Codec,
    measurement: &Measurement<'_>,
) -> Result<(usize, bool), Error> {
    if resume {
        let loaded = store.find(stage.tag()).and_then(|entry| {
            stage_cache::load_into_slot(
                &entry_media(store, &entry),
                stage,
                descriptor,
                output,
                codec,
            )
        });
        return match loaded {
            Some(len) => {
                fstart_log::info!("stage cache: {} loaded from store", stage.name());
                Ok((len, true))
            }
            None => {
                fstart_log::error!("stage cache: no valid {} entry on resume", stage.name());
                Err(Error::NotCached)
            }
        };
    }

    let mut local = *descriptor;
    local.load_addr = 0;
    fstart_load::load_bootstrap_into(media, &local, output, codec, measurement)
        .map_err(Error::Load)?;
    let loaded = usize::try_from(descriptor.loaded_size)
        .map_err(|_| Error::Load(fstart_load::LoadError::Bounds))?;
    let stored = usize::try_from(descriptor.stored_size)
        .map_err(|_| Error::Load(fstart_load::LoadError::Bounds))?;
    // For uncompressed blobs `output[..stored]` already holds the exact
    // verified stored bytes in RAM, avoiding a second flash read.
    let cached = store
        .add(stage.tag(), STAGE_CACHE_HEADER_LEN + stored, 3)
        .ok()
        .and_then(|entry| {
            // SAFETY: a fresh entry nothing else references.
            let slot = unsafe { store.bytes_mut(&entry) };
            if descriptor.compression == fstart_core::ffs::Compression::None
                && stored <= output.len()
            {
                // SAFETY: `output[..stored]` is live verified RAM for this call.
                let in_ram = unsafe { MemoryMapped::from_raw_addr(output.as_ptr() as u64, stored) };
                let in_ram_desc = BootstrapDescriptor {
                    offset: 0,
                    ..*descriptor
                };
                stage_cache::store(slot, stage, &in_ram, &in_ram_desc).ok()
            } else {
                stage_cache::store(slot, stage, media, descriptor).ok()
            }
        })
        .is_some();
    if cached {
        fstart_log::info!("stage cache: {} stored", stage.name());
    } else {
        fstart_log::error!(
            "stage cache: cannot store {} bytes of {}; S3 withheld",
            stored as u32,
            stage.name()
        );
    }
    Ok((loaded, cached))
}

/// Gates S3 advertisement; resume still authenticates the full cached body.
pub fn cached(store: &Store, stages: &[CachedStage]) -> bool {
    stages.iter().all(|&stage| {
        store
            .find(stage.tag())
            .is_some_and(|entry| stage_cache::has_complete_slot(&entry_media(store, &entry), stage))
    })
}
