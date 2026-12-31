// SPDX-License-Identifier: MIT OR Apache-2.0
//! Entry shared by x86 bodies running from a reset prolog or loaded by a PSP.
//! Only the transfer differs. In particular a returned handoff never selects
//! again, and the flash command engine is not involved in choosing a slot.

use core::num::NonZeroU64;
use fstart_core::description::Range;
use fstart_core::ffs::ROOT_SIZE;
use fstart_core::services::MemoryMapped;
use fstart_options::cmos::Ram;

use super::ro::{self, LoadStage, RoBoot, RoPolicy, SlotContract, StageContract, TpmFloorPolicy};
use super::{ActiveSlotHandoff, BootRegion, SlotLayout};
use crate::boot::{self, Codec};

/// The platform supplies an early transport only if it owns the TPM decode
/// before selecting firmware. A required TPM must be present at this point.
pub enum Rollback<'a> {
    Disabled,
    IfPresent(Option<&'a mut dyn fstart_driver_tpm::Transport>),
    Required(&'a mut dyn fstart_driver_tpm::Transport),
}

pub(super) struct Source<'a> {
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
pub(super) unsafe fn resolve<E>(
    label: &str,
    source: Source<'_>,
    stage: SlotContract,
    cmos: &impl Ram,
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
    let outcome = ro::run(
        label,
        layout,
        &trust,
        trust.minimum_security_version.get(),
        &policy,
        cmos,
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

/// Read the retained flash description instead of the slot's unpatched one.
///
/// # Safety
/// `handoff` is the address of the reserved, identity-mapped handoff page. RO
/// wrote a record of the same size immediately after the handoff on slot entry.
pub unsafe fn read_anchor<const N: usize>(
    received: Option<NonZeroU64>,
    handoff: u64,
    own: impl FnOnce() -> [u8; N],
) -> Result<[u8; N], &'static str> {
    let Some(address) = received else {
        return Ok(own());
    };
    let offset = size_of::<ActiveSlotHandoff>();
    if address.get() != handoff || N > 4096 - offset {
        return Err("slot anchor location");
    }
    let mut bytes = [0; N];
    // SAFETY: the source fits in the predecessor's page, separate from the stack.
    unsafe {
        core::ptr::copy_nonoverlapping((handoff as *const u8).add(offset), bytes.as_mut_ptr(), N)
    };
    Ok(bytes)
}

/// A stage that runs at the address where the boot ROM put RO itself.
pub struct Loaded<'a> {
    pub rollback: Rollback<'a>,
    pub ro_ffs: Range,
    pub flash_base: u64,
    pub layout: SlotLayout,
    pub capacity: u32,
    pub stage: StageContract,
    pub workspace: Range,
    pub trampoline: u64,
    pub handoff: u64,
    pub received: Option<NonZeroU64>,
    pub anchor: &'a [u8],
    pub codec: &'a dyn Codec,
}

/// # Safety
/// Called by the BSP before heap use or AP startup. The mapped flash and
/// handoff satisfy `resolve`. The workspace, executable trampoline page and
/// handoff page must be free, identity mapped and disjoint from one another,
/// the stack, live data and the destination. The entry may overwrite RO.
#[cfg(all(feature = "alloc", feature = "runtime"))]
pub unsafe fn loaded(
    label: &str,
    config: Loaded<'_>,
    cmos: &impl Ram,
) -> Result<BootRegion, &'static str> {
    use boot::{Measurement, MemoryWindow};
    use fstart_core::ffs::LocatorBlock;
    if crate::heap_started() || config.anchor.len() > 4096 - size_of::<ActiveSlotHandoff>() {
        return Err("slot workspace");
    }
    let page = |start| MemoryWindow { start, size: 4096 };
    let ranges = [
        page(config.trampoline),
        page(config.handoff),
        MemoryWindow {
            start: config.workspace.base,
            size: config.workspace.size,
        },
        MemoryWindow {
            start: config.stage.load_addr,
            size: config.stage.capacity,
        },
    ];
    if !config.trampoline.is_multiple_of(4096)
        || !config.handoff.is_multiple_of(4096)
        || ranges.iter().enumerate().any(|(i, r)| {
            r.start == 0 || r.size == 0 || ranges[..i].iter().any(|other| other.overlaps(*r))
        })
    {
        return Err("overlapping or invalid slot memory windows");
    }
    if config.received.is_some() {
        // SAFETY: BSP alone, APs fetch the replacement with their caches off.
        unsafe { fstart_arch::x86::writeback_invalidate_caches() };
    }
    let source = Source {
        rollback: config.rollback,
        start: ro::Start::Reset,
        ro_ffs: config.ro_ffs,
        flash_base: config.flash_base,
        layout: config.layout,
        capacity: config.capacity,
        handoff: config.handoff,
        received: config.received,
    };
    let load = &mut |media: &crate::root::SliceBootMedia<'_, MemoryMapped>,
                     stage: &ro::BootstrapDescriptor,
                     _: &boot::MemoryPolicy<'_>| {
        // SAFETY: the workspace is free before the heap starts. The loader
        // checks its length against the verified stage and codec scratch.
        let bytes = unsafe {
            core::slice::from_raw_parts_mut(
                config.workspace.base as *mut u8,
                config.workspace.size as usize,
            )
        };
        boot::load_bootstrap_into(media, stage, bytes, config.codec, &Measurement::NONE)?;
        Ok(stage.loaded_size)
    };
    let enter = |size, _| {
        // SAFETY: bounds checked above, the source is on the current stack or
        // in RO. The trampoline is outside both images and their stacks.
        unsafe {
            let dst = (config.handoff as *mut u8).add(size_of::<ActiveSlotHandoff>());
            core::ptr::copy_nonoverlapping(config.anchor.as_ptr(), dst, config.anchor.len());
            fstart_arch::x86::boot::prolog::load_and_jump_from(
                config.trampoline,
                config.stage.load_addr,
                config.workspace.base,
                size,
                config.handoff,
            )
        }
    };
    // SAFETY: the boot ROM contract and disjoint ranges above.
    let region = unsafe {
        resolve(
            label,
            source,
            SlotContract::Single(config.stage),
            cmos,
            load,
            enter,
        )
    }?;
    if region.rw_slot().is_some() {
        let locator = LocatorBlock {
            root_size: (ROOT_SIZE as u32).into(),
            total_image_size: (region.ffs.size as u32).into(),
            ..LocatorBlock::placeholder()
        };
        // SAFETY: only the BSP runs; a loaded copy has no embedded locator.
        unsafe { crate::anchor::install_locator(locator, region.ffs.size) }
            .map_err(|_| "slot locator")?;
    }
    Ok(region)
}
