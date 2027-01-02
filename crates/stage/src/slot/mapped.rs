// SPDX-License-Identifier: MIT OR Apache-2.0
//! Authenticate a mapped slot or resume entry from its protected predecessor.
//! Only the transfer differs. In particular a returned handoff never selects
//! again, and the flash command engine is not involved in choosing a slot.

use super::tries::Storage;
use core::num::NonZeroU64;
use fstart_core::description::Range;
use fstart_core::ffs::ROOT_SIZE;
use fstart_core::services::MemoryMapped;

use super::ro::{self, LoadStage, RoBoot, RoPolicy, SlotContract, TpmFloorPolicy};
use super::{ActiveSlotHandoff, BootRegion, SlotLayout};
use crate::boot;

/// The reset bank reserves its final sector for the placement record. The
/// linked firmware range is the full second bank, including all copies.
///
/// # Safety
/// The sector immediately below `firmware` must be immutable mapped flash.
/// Flash starts at physical address zero and remains readable on slot entry.
pub unsafe fn bank(firmware: Range) -> Result<Option<(Range, SlotLayout)>, &'static str> {
    use fstart_ffs::{bank::BankMap, slot_state::SECTOR_SIZE};
    use zerocopy::FromBytes;
    let start = u32::try_from(firmware.base).map_err(|_| "bank origin")?;
    let end = firmware
        .base
        .checked_add(firmware.size)
        .and_then(|end| u32::try_from(end).ok())
        .ok_or("bank end")?;
    let at = firmware
        .base
        .checked_sub(SECTOR_SIZE as u64)
        .filter(|at| *at != 0)
        .ok_or("bank metadata")?;
    // SAFETY: immutable bytes in the reset bank, within the reserved sector.
    let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, size_of::<BankMap>()) };
    let map = BankMap::ref_from_bytes(bytes).map_err(|_| "bank metadata")?;
    Ok(map
        .decode(start..end)?
        .map(|(ro, layout)| (Range::new(ro.into(), (end - ro).into()), layout)))
}

/// The platform supplies an early transport only if it owns the TPM decode
/// before selecting firmware. A required TPM must be present at this point.
pub enum Rollback<'a> {
    Disabled,
    IfPresent(Option<&'a mut dyn fstart_driver_tpm::Transport>),
    Required(&'a mut dyn fstart_driver_tpm::Transport),
}

pub struct Source<'a> {
    pub rollback: Rollback<'a>,
    pub start: ro::Start,
    pub ro_ffs: Range,
    pub flash_base: u64,
    pub layout: SlotLayout,
    pub capacity: u32,
    pub handoff: u64,
    pub received: Option<NonZeroU64>,
}

/// # Safety
/// The BSP owns the mapped flash window and reserved handoff page for this
/// boot. `enter` leaves the page intact. A nonzero entry pointer can only
/// come from the trusted predecessor, not retained RAM after a reset.
pub unsafe fn resolve<E>(
    label: &str,
    source: Source<'_>,
    stage: SlotContract,
    storage: &impl Storage,
    load: &mut LoadStage<'_, MemoryMapped, E>,
    enter: impl FnOnce(E, u64) -> Result<core::convert::Infallible, &'static str>,
) -> Result<BootRegion, &'static str> {
    // SAFETY: caller's contract.
    unsafe { resolve_with::<ro::NoExtraAssets, E>(label, source, stage, storage, load, enter) }
}

/// Like [`resolve`], also checking platform-supplied in-place slot assets `A`.
///
/// # Safety
/// Same as [`resolve`].
pub unsafe fn resolve_with<A: ro::SlotAssetCheck, E>(
    label: &str,
    source: Source<'_>,
    stage: SlotContract,
    storage: &impl Storage,
    load: &mut LoadStage<'_, MemoryMapped, E>,
    enter: impl FnOnce(E, u64) -> Result<core::convert::Infallible, &'static str>,
) -> Result<BootRegion, &'static str> {
    let Source {
        rollback,
        start,
        ro_ffs,
        flash_base,
        layout,
        capacity,
        handoff,
        received,
    } = source;
    if let Some(address) = received {
        if address.get() != handoff {
            return Err("slot handoff address");
        }
        // SAFETY: exactly the page the predecessor reserved and wrote.
        let record = unsafe { ActiveSlotHandoff::read_from_addr(handoff) }.ok_or("slot handoff")?;
        let region = BootRegion::from_rw_handoff(record, layout, flash_base, capacity)
            .ok_or("slot bounds")?;
        // SAFETY: checked against the independent flash window above.
        unsafe { checked_root(&region) }?;
        return Ok(region);
    }
    let trust = crate::anchor::trust().ok_or("RO trust block")?;
    let (tpm, transport) = match rollback {
        Rollback::Disabled => (TpmFloorPolicy::Disabled, None),
        Rollback::IfPresent(device) => (TpmFloorPolicy::IfPresent, device),
        Rollback::Required(device) => (TpmFloorPolicy::Required, Some(device)),
    };
    let policy = RoPolicy {
        start,
        flash_capacity: capacity,
        stage,
        tpm,
        rollback_nv_index: fstart_driver_tpm::tpm20::ROLLBACK_NV_INDEX,
        ro_below_floor: Default::default(),
    };
    // SAFETY: the source names this boot's mapped flash, not a writable SPI service.
    let media = unsafe { MemoryMapped::from_raw_addr(flash_base, capacity as usize) };
    let outcome = ro::run_with_assets::<A, _, _, _>(
        label,
        layout,
        &trust,
        trust.minimum_security_version.get(),
        &policy,
        storage,
        &media,
        transport,
        load,
    )
    .map_err(|halt| halt.reason())?;
    match outcome {
        RoBoot::Ro(ro) => Ok(BootRegion::recovery(ro_ffs, ro.handoff(layout), ro.reason)),
        RoBoot::Rw(rw) => {
            // SAFETY: the page does not overlap the selected body or live stack.
            unsafe { rw.handoff(layout).write_to_addr(handoff) };
            let base = flash_base + u64::from(rw.extent.offset);
            fstart_log::flush();
            match enter(rw.stage, base)? {}
        }
    }
}

/// The signed root to measure and mount, bound to the decision RO made.
///
/// # Safety
/// The active FFS must still be mapped and readable at its physical address.
pub unsafe fn checked_root(region: &BootRegion) -> Result<Option<[u8; ROOT_SIZE]>, &'static str> {
    if region.rw_slot().is_none() {
        return Ok(None);
    }
    let handoff = region.handoff().ok_or("slot handoff")?;
    let mut root = [0; ROOT_SIZE];
    // SAFETY: the caller retains this mapping for the read.
    let media = unsafe { MemoryMapped::from_raw_addr(region.ffs.base, region.ffs.size as usize) };
    boot::read_exact(&media, 0, &mut root).map_err(|_| "slot root outside flash")?;
    if fstart_crypto::digest::hash_sha256(&root) != handoff.root_digest {
        return Err("slot root changed");
    }
    Ok(Some(root))
}
