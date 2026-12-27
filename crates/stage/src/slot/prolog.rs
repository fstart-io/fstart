// SPDX-License-Identifier: MIT OR Apache-2.0
//! The first stage of a flash whose RO is a prolog and a body: every x86-64
//! board that starts at the reset vector.
//!
//! RO's body and the one in a slot are the same image. [`select`] runs in both:
//! RO chooses a slot and enters its body, mapped in place at its alias or copied
//! to the RAM it is linked at; a slot's body checks what RO handed it. A
//! platform gives the flash with the slots' state.

use fstart_arch::x86::boot::prolog::{self, PrologConfig};
use fstart_core::description::Range;
use fstart_core::services::{FlashRegion, MemoryMapped};

use super::ro::{BootstrapDescriptor, BootstrapRole, SlotContract, verify_stored_stage};
use super::ro::{RoPolicy, RwBoot, SlotView, StageContract, StageStart, resolve};
use super::{ActiveSlotHandoff, BootRegion, SlotLayout};

static ENTRY: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Keep what the body got in `%rdi` for [`select`]. A platform's `entry!` calls
/// it before the board's `main`.
pub fn set_entry(handoff: usize) {
    ENTRY.store(handoff, core::sync::atomic::Ordering::Relaxed);
}

/// Whether a body linked at `load_addr` runs in place, through page tables.
const fn at_alias(load_addr: u64) -> bool {
    load_addr >= 1 << 32
}

/// The flash from the slots' state up to RO's part, as offsets in the part. The
/// slot layout counts from its start.
pub fn extent(prolog: &PrologConfig) -> Option<core::ops::Range<u32>> {
    Some(prolog.slots.state.get()..prolog.ro_flash_offset()?)
}

/// The body a slot must have for this RO. `capacity`: the bytes from its load
/// address on that it may take.
pub fn body(prolog: &PrologConfig, role: BootstrapRole, capacity: u64) -> StageContract {
    StageContract {
        role,
        load_addr: prolog.body_entry.get(),
        capacity,
        start: StageStart::Stored,
    }
}

/// The region this boot runs from. RO does not return if a slot boots.
/// `stages`: what a slot has to have. `open`
/// gives RO the flash at [`extent`]; it is not called in a plain image or a
/// slot. Halt on an error.
pub fn select<F: FlashRegion>(
    label: &str,
    stages: impl FnOnce(&PrologConfig) -> SlotContract,
    open: impl FnOnce(&PrologConfig, core::ops::Range<u32>) -> Result<F, &'static str>,
) -> Result<BootRegion, &'static str> {
    let config = prolog::read().ok_or("prolog configuration")?;
    let ro_ffs = Range::new(config.region_base.get(), config.region_size.get());
    let layout = SlotLayout::of(&config.slots);
    let handoff = match ENTRY.load(core::sync::atomic::Ordering::Relaxed) as u64 {
        0 => None,
        address => {
            let size = size_of::<ActiveSlotHandoff>() as u64;
            if layout.is_none() || !config.contains_handoff(address, size) {
                return Err("slot handoff address");
            }
            // SAFETY: it lies in the reserved, identity-mapped page of the
            // prolog's RAM that RO wrote it to.
            let handoff = unsafe { ActiveSlotHandoff::read_from_addr(address) };
            Some(handoff.ok_or("slot handoff")?)
        }
    };
    let Some(layout) = layout else {
        return Ok(BootRegion::plain(ro_ffs));
    };
    let extent = extent(&config).ok_or("slot area")?;
    let base = config.flash_base.get() + u64::from(extent.start);
    // SAFETY: the flash is identity-mapped below 4 GiB for good, and reads as
    // memory whenever no command of the platform's flash driver runs.
    let media = unsafe { MemoryMapped::from_raw_addr(base, extent.len()) };
    let enter = |rw: &RwBoot<BootstrapDescriptor>| {
        let handoff = config.handoff_addr();
        let phys = base + u64::from(rw.extent.offset) + rw.stage.offset;
        let size = rw.stage.stored_size;
        // SAFETY: the page in the reserved prolog RAM, apart from the body's
        // image, BSS, heap and stack.
        unsafe { rw.handoff(layout).write_to_addr(handoff) };
        if at_alias(rw.stage.load_addr) {
            // SAFETY: this is RO, with its own prolog. `phys` is the body RO
            // verified for the alias.
            return unsafe { prolog::map_and_jump(&config, phys, size, handoff) }
                .map_err(|_| "slot alias tables");
        }
        // SAFETY: the trampoline is in the prolog, outside the DRAM body. `phys`
        // is the body RO verified for its address, in flash and so apart from
        // it.
        unsafe { prolog::load_and_jump(rw.stage.load_addr, phys, size, handoff) }
    };
    resolve(
        label,
        &SlotView {
            layout,
            media: &media,
            base,
            ro_ffs,
        },
        handoff,
        crate::anchor::trust().as_ref(),
        &RoPolicy::without_tpm(stages(&config)),
        || open(&config, extent.clone()),
        None::<&mut fstart_driver_tpm::tis::Tis<fstart_arch::x86::Udelay>>,
        &mut verify_stored_stage,
        enter,
    )
}
