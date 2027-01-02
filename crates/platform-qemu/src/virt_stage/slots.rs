//! Which firmware of a slot image the AArch64 virt machine runs.
//!
//! Reset always starts RO's stage in the first flash bank. RO checks the slot
//! it chooses and starts that slot's own stage in place, which relocates over
//! RO like any reset does. The flash address a stage was entered at tells the
//! two apart, so a handoff left in RAM by an earlier boot is never read.

use core::num::NonZeroU64;

use fstart_arch::aarch64::{boot_dtb_addr, chain};
use fstart_core::description::Range;
use fstart_core::layout::{Layout, Region, RegionKind};
use fstart_stage::boot::MemoryWindow;
use fstart_stage::slot::mapped::{self, Rollback, Source};
use fstart_stage::slot::ro::{
    BootstrapDescriptor, BootstrapRole, SlotContract, StageContract, StageStart, Start,
    verify_stored_stage,
};
use fstart_stage::slot::{ActiveSlotHandoff, BootRegion, tries};

fn window(region: Region) -> MemoryWindow {
    MemoryWindow {
        start: region.base,
        size: region.size,
    }
}

/// The reserved page RO leaves its decision in, clear of everything the next
/// stage writes before it reads the page, and of the device tree.
fn handoff_page(
    layout: &Layout<'_>,
    ram_base: u64,
    dtb: MemoryWindow,
) -> Result<NonZeroU64, &'static str> {
    let page = layout
        .region(RegionKind::Reserved)
        .map(window)
        .ok_or("no slot handoff page")?;
    let overlaps = [RegionKind::Execution, RegionKind::Writable]
        .into_iter()
        .filter_map(|kind| layout.region(kind).map(window))
        .chain([dtb])
        .any(|live| live.overlaps(page));
    if page.start < ram_base || page.size < size_of::<ActiveSlotHandoff>() as u64 || overlaps {
        return Err("slot handoff page");
    }
    NonZeroU64::new(page.start).ok_or("slot handoff page")
}

/// The firmware this stage belongs to. In RO this starts the slot it chooses
/// and returns only for a plain image or a recovery.
pub(super) fn resolve(
    label: &str,
    layout: &Layout<'_>,
    ram_base: u64,
    dtb: u64,
) -> Result<BootRegion, &'static str> {
    let region = |kind| layout.region(kind).ok_or("stage layout");
    let firmware = region(RegionKind::Firmware)?;
    let firmware = Range::new(firmware.base, firmware.size);
    let entry = chain::entry_address();
    let from_reset = entry == region(RegionKind::Image)?.base;
    // SAFETY: the entry maps all of the flash, for as long as the stage runs.
    let Some((ro_ffs, slots)) = (unsafe { mapped::bank(firmware) })? else {
        return if from_reset {
            Ok(BootRegion::plain(firmware))
        } else {
            Err("plain image not entered from reset")
        };
    };
    let dtb = crate::boot::dtb_window(dtb, ram_base).map_err(|_| "device tree")?;
    let handoff = handoff_page(layout, ram_base, dtb)?;
    let execution = region(RegionKind::Execution)?;
    let source = Source {
        rollback: Rollback::Disabled,
        start: Start::Reset,
        ro_ffs,
        // Slot offsets are CPU addresses: the flash starts at 0.
        flash_base: 0,
        layout: slots,
        capacity: u32::try_from(ro_ffs.base).map_err(|_| "RO flash offset")?,
        handoff: handoff.get(),
        received: (!from_reset).then_some(handoff),
    };
    let contract = SlotContract::Single(StageContract {
        role: BootstrapRole::Mainstage,
        load_addr: execution.base,
        capacity: execution.size,
        start: StageStart::Stored,
    });
    let enter = |stage: BootstrapDescriptor, base: u64| {
        let body = base.checked_add(stage.offset).ok_or("slot address")?;
        // SAFETY: a verified stage of this machine, entered at its first byte
        // in flash. It writes the execution and writable reservations, which
        // hold neither the handoff nor the device tree. Nothing has started
        // DMA, and this is long before any switch to the non-secure world.
        unsafe { chain::enter_stage(body, boot_dtb_addr()) }
    };
    // SAFETY: the flash is mapped and nothing writes it. The page is reserved
    // and `enter` keeps it. It counts as received only if this stage was
    // entered outside the reset image, which only RO's `enter` does.
    let region = unsafe {
        mapped::resolve(
            label,
            source,
            contract,
            &tries::Unavailable,
            &mut verify_stored_stage,
            enter,
        )
    }?;
    let ffs = region.ffs;
    if region.rw_slot().is_some() && !(ffs.base..ffs.base + ffs.size).contains(&entry) {
        return Err("running stage is outside its slot");
    }
    fstart_log::info!("boot: region={}", region.label());
    Ok(region)
}
