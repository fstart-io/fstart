// SPDX-License-Identifier: MIT OR Apache-2.0
//! Slot entry for a flash whose RO is a prolog and a body
//! ([`fstart_arch::x86::boot::prolog`]).
//!
//! RO's body and the one in a slot are the same image, and [`resolve`] runs in
//! both: RO chooses a slot and enters its body, a slot's body checks what RO
//! handed it.

use core::sync::atomic::{AtomicUsize, Ordering};

use fstart_arch::x86::boot::paging::{XipAliasTables, read_cr3};
use fstart_arch::x86::boot::prolog::{
    self, PrologConfig, load_and_jump, xip_alias_switch_and_jump,
};
use fstart_core::description::Range;
use fstart_core::services::{BootMedia, ServiceError};
use fstart_options::cmos::Ram;

use super::ro::{
    Halt, RoBelowFloorPolicy, RoBoot, RoPolicy, StageContract, StageStart, TpmFloorPolicy, run,
    verify_stored_stage,
};
use super::{ActiveSlotHandoff, BootRegion, SlotLayout};

static ENTRY_HANDOFF: AtomicUsize = AtomicUsize::new(0);

/// Keep the handoff pointer the body got in `%rdi` (0 when entered from the RO
/// reset prolog) for [`resolve`].
pub fn set_entry_handoff(handoff: usize) {
    ENTRY_HANDOFF.store(handoff, Ordering::Relaxed);
}

/// The body a slot must have for this RO: linked where RO's own is, and mapped
/// or copied as it is stored. `capacity` counts from that address.
pub fn stage_contract(prolog: &PrologConfig, capacity: u64) -> StageContract {
    StageContract {
        role: super::ro::BootstrapRole::Mainstage,
        load_addr: prolog.body_entry.get(),
        capacity,
        start: StageStart::Stored,
    }
}

/// Why this boot cannot go on. The caller halts.
#[derive(Debug, Clone, Copy)]
pub enum ResolveError {
    /// This part of the prolog's record, the image or the handoff is bad.
    Invalid(&'static str),
    /// `open` failed.
    Flash(ServiceError),
    /// RO's policy stops the boot.
    Halt(Halt),
}
use ResolveError::Invalid;

/// Resolve which region this boot runs from:
/// - Non-null handoff: validate it against the RO prolog's layout and
///   continue in that slot.
/// - Null handoff in a plain image: continue directly in RO.
/// - Null handoff in an RO/A or RO/A/B image: run [`run`], either entering the
///   selected RW slot via the prolog trampoline or continuing in RO as a
///   recovery boot.
///
/// `capacity` is the size a slot's body may have. `open` gets the physical
/// flash base and the bytes below RO, and returns a view of the flash there.
/// Only RO choosing a slot calls the two. It counts a slot's tries in `cmos`.
///
/// # Safety
/// The boot CPU calls this alone and once, in a body linked behind a prolog
/// (`X86PrologBody` in fstart-image-build) that passed its `%rdi` to
/// [`set_entry_handoff`]. In RO and in a slot, the prolog's RAM works and is
/// identity-mapped: the handoff is there. In RO:
/// - Every slot signed for this image family has a body linked for the same
///   prolog and RAM. Only its load address and size are checked.
/// - That body keeps the prolog's RAM reserved for as long as it runs on the
///   page tables there, or on tables that took over its alias from them
///   ([`XipAliasTables::build_from_cr3`]). A copied body starts on RO's.
/// - CR3 still names the tables the prolog built in its RAM, not a copy.
/// - `capacity` bytes from a body's address below 4 GiB on are RAM that works
///   already and that the copy may overwrite.
/// - The view shows the flash that is mapped at the base `open` gets, and that
///   flash reads as memory.
pub unsafe fn resolve<M: BootMedia>(
    label: &str,
    capacity: impl FnOnce(&PrologConfig) -> Option<u64>,
    cmos: &impl Ram,
    open: impl FnOnce(u64, u32) -> Result<M, ServiceError>,
) -> Result<BootRegion, ResolveError> {
    let prolog = prolog::read().ok_or(Invalid("prolog configuration"))?;
    let flash_base = prolog.flash_base.get();
    let body_entry = prolog.body_entry.get();
    let ro_ffs = Range::new(prolog.region_base.get(), prolog.region_size.get());
    let slot_layout = SlotLayout::from_prolog(&prolog);
    let handoff_ptr = ENTRY_HANDOFF.load(Ordering::Relaxed) as u64;

    if handoff_ptr != 0 {
        let valid = slot_layout.and_then(|expected_layout| {
            let ro_offset = prolog.ro_flash_offset()?;
            if !prolog.contains_handoff(
                handoff_ptr,
                core::mem::size_of::<ActiveSlotHandoff>() as u64,
            ) {
                return None;
            }
            // SAFETY: `contains_handoff` confirmed `handoff_ptr` lies inside
            // the reserved, identity-mapped prolog handoff page.
            let handoff = unsafe { ActiveSlotHandoff::read_from_addr(handoff_ptr) }?;
            BootRegion::from_rw_handoff(handoff, expected_layout, flash_base, ro_offset)
        });
        return valid.ok_or(Invalid("slot handoff"));
    }

    let Some(layout) = slot_layout else {
        return Ok(BootRegion::plain(ro_ffs));
    };
    let ro_offset = prolog.ro_flash_offset().ok_or(Invalid("RO flash offset"))?;
    let capacity = capacity(&prolog).ok_or(Invalid("stage window"))?;
    let trust = crate::anchor::trust().ok_or(Invalid("TrustBlock"))?;

    let media = open(flash_base, ro_offset).map_err(ResolveError::Flash)?;
    let ro_policy = RoPolicy {
        start: super::ro::Start::Reset,
        flash_capacity: ro_offset,
        tpm: TpmFloorPolicy::Disabled,
        rollback_nv_index: 0,
        stage: super::ro::SlotContract::Single(stage_contract(&prolog, capacity)),
        ro_below_floor: RoBelowFloorPolicy::default(),
    };
    let tpm: Option<&mut fstart_driver_tpm::tis::Tis<fstart_arch::x86::Udelay>> = None;
    let outcome = run(
        label,
        layout,
        &trust,
        trust.minimum_security_version.get(),
        &ro_policy,
        cmos,
        &media,
        tpm,
        &mut verify_stored_stage,
    )
    .map_err(ResolveError::Halt)?;

    match outcome {
        RoBoot::Ro(recovery) => Ok(BootRegion::recovery(
            ro_ffs,
            recovery.handoff(layout),
            recovery.reason,
        )),
        RoBoot::Rw(rw) => {
            let stage_phys = flash_base
                .checked_add(u64::from(rw.extent.offset))
                .and_then(|slot_phys| slot_phys.checked_add(rw.stage.offset))
                .ok_or(Invalid("slot address"))?;
            let stage_size = rw.stage.stored_size;
            let handoff_addr = prolog.handoff_addr();
            let handoff = rw.handoff(layout);
            // SAFETY: `handoff_addr` sits in the reserved prolog RAM span (DRAM
            // or cache-as-RAM), disjoint from the body image, BSS, heap, and
            // stack.
            unsafe { handoff.write_to_addr(handoff_addr) };

            if body_entry >= 1 << 32 {
                let tables_ptr = prolog.slot_alias_tables_addr() as *mut XipAliasTables;
                // SAFETY: `slot_alias_tables_addr` is a 4-page, 4 KiB-aligned
                // buffer in reserved prolog RAM, disjoint from the body's
                // writable RAM and from RO's live tables, which the caller
                // left where the prolog built them. The slot keeps both
                // reserved, as the caller promises.
                let build_res = unsafe {
                    (*tables_ptr).build_from_cr3(read_cr3(), body_entry, stage_phys, stage_size)
                };
                let new_cr3 = build_res.map_err(|_| Invalid("slot XIP alias tables"))?;
                fstart_log::info!(
                    "{}: entering slot {} via XIP alias (phys={:#x} vaddr={:#x} size={:#x})",
                    label,
                    rw.slot.name(),
                    stage_phys,
                    body_entry,
                    stage_size,
                );
                // SAFETY: the trampoline in PROLOG is identity mapped in
                // both old and new CR3; `new_cr3` maps `body_entry` read-only
                // to the verified slot stage, which the caller's view and the
                // mapped flash agree on; `handoff_addr` is outside BSS/stack.
                unsafe { xip_alias_switch_and_jump(body_entry, handoff_addr, new_cr3) }
            } else {
                fstart_log::info!(
                    "{}: entering slot {} via load-and-jump (src={:#x} dst={:#x} size={:#x})",
                    label,
                    rw.slot.name(),
                    stage_phys,
                    body_entry,
                    stage_size,
                );
                // SAFETY: the trampoline in PROLOG sits outside the body's
                // RAM, which the caller lets us overwrite;
                // `stage_phys..+stage_size` is verified flash outside RAM,
                // and `handoff_addr` is outside the body, BSS, and stack.
                unsafe { load_and_jump(body_entry, stage_phys, stage_size, handoff_addr) }
            }
        }
    }
}
