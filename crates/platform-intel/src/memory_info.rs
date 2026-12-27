//! What raminit found out, handed on through the firmware store: the DRAM
//! inventory for the SMBIOS writer and the driver's own hand-off.

use fstart_core::{memory_info::MemoryInfo, services::ServiceError};
use fstart_store::{Store, tag};

/// Publish the inventory raminit reports, if any. A resume reuses the entry
/// of the cold boot.
pub(crate) fn publish(store: &mut Store, info: Option<&MemoryInfo>) -> Result<(), ServiceError> {
    use zerocopy::IntoBytes;
    let Some(info) = info else {
        return Ok(());
    };
    let bytes = info.as_bytes();
    let entry = store
        .find(tag::MEMORY_INFO)
        .filter(|entry| entry.len() == bytes.len())
        .map_or_else(|| store.add(tag::MEMORY_INFO, bytes.len(), 3), Ok)
        .map_err(|_| ServiceError::InvalidParam)?;
    // SAFETY: a store entry owned by the inventory.
    unsafe { store.bytes_mut(&entry) }.copy_from_slice(bytes);
    Ok(())
}

/// The inventory raminit published, if any.
#[cfg(feature = "bundle")]
pub(crate) fn read(store: &Store) -> Option<MemoryInfo> {
    let entry = store.find(tag::MEMORY_INFO)?;
    // SAFETY: the entry holds the record the CAR stage wrote.
    MemoryInfo::from_bytes(unsafe { store.bytes_mut(&entry) }).copied()
}

/// Keep what the northbridge driver leaves for the ramstage's, if anything. A
/// resume overwrites the cold boot's.
#[cfg(target_arch = "x86_64")]
pub(crate) fn hand_off(store: &mut Store, handoff: Option<u64>) -> Result<(), ServiceError> {
    let Some(handoff) = handoff else {
        return Ok(());
    };
    let entry = store
        .find(tag::MEMORY_HANDOFF)
        .map_or_else(|| store.add(tag::MEMORY_HANDOFF, 8, 3), Ok)
        .ok()
        .filter(|entry| entry.len() == size_of::<u64>())
        .ok_or(ServiceError::InvalidParam)?;
    // SAFETY: a store entry owned by the hand-off.
    unsafe { store.bytes_mut(&entry) }.copy_from_slice(&handoff.to_le_bytes());
    Ok(())
}

/// What the bootblock's northbridge driver left ([`hand_off`]).
#[cfg(target_arch = "x86_64")]
pub(crate) fn handed_off(store: &Store) -> Result<Option<u64>, ServiceError> {
    let Some(entry) = store.find(tag::MEMORY_HANDOFF) else {
        return Ok(None);
    };
    // SAFETY: the entry holds what the bootblock wrote.
    <[u8; 8]>::try_from(&*unsafe { store.bytes_mut(&entry) })
        .map(|handoff| Some(u64::from_le_bytes(handoff)))
        .map_err(|_| ServiceError::InvalidParam)
}
