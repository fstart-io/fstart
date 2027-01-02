// SPDX-License-Identifier: MIT OR Apache-2.0
//! Entry from an x86 reset prolog. The first stage can run at a virtual
//! alias of its flash pages, or at a fixed address in RAM.

use super::tries::Storage;
use core::num::NonZeroU64;
use core::sync::atomic::{AtomicUsize, Ordering};
use fstart_arch::x86::boot::prolog::{self, PrologConfig};
use fstart_core::description::Range;

use super::ro::{
    BootstrapDescriptor, BootstrapRole, SlotContract, StageContract, StageStart,
    verify_stored_stage,
};
use super::{BootRegion, SlotLayout, mapped};

const _: () =
    assert!(size_of::<super::ActiveSlotHandoff>() as u64 <= fstart_core::prolog::CAR_HANDOFF_SIZE);
static ENTRY_HANDOFF: AtomicUsize = AtomicUsize::new(0);

/// Save the first argument of the body before entering Rust board code.
pub fn set_entry_handoff(handoff: usize) {
    ENTRY_HANDOFF.store(handoff, Ordering::Relaxed);
}

/// The slot's first stage must be linked for the same address as RO's copy.
pub fn body(prolog: &PrologConfig, role: BootstrapRole, capacity: u64) -> StageContract {
    StageContract {
        role,
        load_addr: prolog.body_entry.get(),
        capacity,
        start: StageStart::Stored,
    }
}

/// # Safety
/// Called once on the BSP after `set_entry_handoff`. The prolog, mapped flash
/// and handoff page remain identity mapped, with the prolog's page tables
/// active. The platform reserves that memory for as long as it is in use.
/// A body linked below 4 GiB may overwrite its whole destination in RAM;
/// the prolog trampoline and the handoff page lie outside it.
pub unsafe fn resolve(
    label: &str,
    start: super::ro::Start,
    rollback: mapped::Rollback<'_>,
    stages: impl FnOnce(&PrologConfig) -> Option<SlotContract>,
    storage: &impl Storage,
) -> Result<BootRegion, &'static str> {
    // SAFETY: caller's contract.
    unsafe { resolve_with::<super::ro::NoExtraAssets>(label, start, rollback, stages, storage) }
}

/// Like [`resolve`], also checking platform-supplied in-place slot assets `A`.
///
/// # Safety
/// Same as [`resolve`].
pub unsafe fn resolve_with<A: super::ro::SlotAssetCheck>(
    label: &str,
    start: super::ro::Start,
    rollback: mapped::Rollback<'_>,
    stages: impl FnOnce(&PrologConfig) -> Option<SlotContract>,
    storage: &impl Storage,
) -> Result<BootRegion, &'static str> {
    let config = prolog::read().ok_or("prolog configuration")?;
    let ro_ffs = Range::new(config.region_base.get(), config.region_size.get());
    let received = NonZeroU64::new(ENTRY_HANDOFF.load(Ordering::Relaxed) as u64);
    let Some(layout) = SlotLayout::from_prolog(&config) else {
        return if received.is_none() && config.slot_count.get() == 0 {
            Ok(BootRegion::plain(ro_ffs))
        } else {
            Err("invalid slot layout or unexpected handoff")
        };
    };
    let handoff = config.handoff_addr();
    let source = mapped::Source {
        rollback,
        start,
        ro_ffs,
        flash_base: config.flash_base.get(),
        layout,
        capacity: config.ro_flash_offset().ok_or("RO flash offset")?,
        handoff,
        received,
    };
    let contract = stages(&config).ok_or("stage window")?;
    let enter = |stage: BootstrapDescriptor, base: u64| {
        let phys = base.checked_add(stage.offset).ok_or("slot address")?;
        let entry = config.body_entry.get();
        // SAFETY: the selected range is verified and the trampoline is
        // identity mapped across the switch or outside the copied body.
        unsafe {
            if entry >= 1 << 32 {
                prolog::map_and_jump(&config, phys, stage.stored_size, handoff)
                    .map_err(|_| "slot alias")
            } else {
                prolog::load_and_jump(entry, phys, stage.stored_size, handoff)
            }
        }
    };
    // SAFETY: mapped flash, live prolog tables and the reserved page as above.
    unsafe {
        mapped::resolve_with::<A, _>(
            label,
            source,
            contract,
            storage,
            &mut verify_stored_stage,
            enter,
        )
    }
}
