//! An RO/A or RO/A/B flash: which copy of the firmware this boot runs.
//!
//! Every copy is the same reset image. The PSP starts RO's, which picks a
//! slot ([`fstart_stage::slot::ro`]), decodes the slot's stage, copies it
//! over itself and enters it. Without a bootable slot RO goes on as the
//! recovery firmware. Offsets count from the slots' state, so neither the
//! flash driver nor the slot code reaches the PSP's part of the flash.

use crate::layout::Region;
use crate::sp3::layout::{self, RESET, SLOT_HANDOFF, SLOT_TRAMPOLINE, SLOT_WORKSPACE};
use fstart_amdfw_format::anchor::{ANCHOR_SIZE, FlashAnchor};
use fstart_arch::x86::{boot::prolog, psp_reset};
use fstart_core::description::Range;
use fstart_core::ffs::locator::{LocatorBlock, ROOT_SIZE};
use fstart_core::services::MemoryMapped;
use fstart_driver_amd::ccx::tsc::Tsc;
use fstart_driver_amd::fch::spi::{
    Sharing,
    flash::{Extent, Flash},
};
use fstart_stage::slot::ro::{self, RoBoot, RoPolicy, StageContract, StageStart, TpmFloorPolicy};
use fstart_stage::slot::{ActiveSlotHandoff, BootRegion, SECTOR_SIZE, SlotExtent, SlotLayout};
use zerocopy::IntoBytes;

use super::{OrHalt, fail};

/// The slots of the flash and the region this boot runs from.
#[cfg(feature = "payload-uefi")]
pub(crate) struct Booted {
    pub slots: Slots,
    pub region: BootRegion,
}

/// How the OS resets a board with an updater: CPU-only (CF9h = 4), which
/// keeps the variables it left in RAM. A full reset clears the RAM. The
/// updater follows up with one once they are stored.
#[cfg(feature = "payload-uefi")]
pub(crate) const OS_RESET: fstart_acpi::platform::ResetReg = fstart_acpi::platform::ResetReg::Io {
    port: 0xcf9,
    value: 0x04,
};

/// The stage of a slot: this reset image, at the same address.
const STAGE: StageContract = StageContract {
    load_addr: RESET.destination,
    capacity: RESET.size as u64,
    start: StageStart::Loaded {
        compression: crate::compression::STAGE,
        workspace: SLOT_WORKSPACE.size,
    },
};

const ANCHOR_AT: u64 = SLOT_HANDOFF.base + size_of::<ActiveSlotHandoff>() as u64;
const _: () = assert!(ANCHOR_AT + ANCHOR_SIZE as u64 <= SLOT_HANDOFF.end());

/// The slots of a flash, in the view RO and the stage share.
#[derive(Clone, Copy)]
pub(crate) struct Slots {
    pub layout: SlotLayout,
    /// The flash from the slots' state up to RO's FFS.
    pub extent: Extent,
}

impl Slots {
    pub(crate) fn of(anchor: &FlashAnchor) -> Option<Self> {
        let size = anchor.slot_size.get();
        let slot = |index: u32| SlotExtent {
            offset: 2 * SECTOR_SIZE as u32 + index * size,
            size,
        };
        let (state_sector_0, state_sector_1) = (0, SECTOR_SIZE as u32);
        let layout = match anchor.slot_count.get() {
            1 => SlotLayout::RoA {
                state_sector_0,
                state_sector_1,
                slot_a: slot(0),
            },
            2 => SlotLayout::RoAB {
                state_sector_0,
                state_sector_1,
                slot_a: slot(0),
                slot_b: slot(1),
            },
            _ => return None,
        };
        let offset = anchor.slot_state.get();
        let size = (anchor.ffs_offset.get().checked_sub(offset)).or_halt("slot layout");
        layout.validate(size).or_halt("slot layout");
        Some(Self {
            layout,
            extent: Extent { offset, size },
        })
    }

    /// The slots through ROM2, which has to show the lower half.
    fn window(&self, page: u8) -> Region {
        if page != 0 {
            fail("slots outside the lower flash half");
        }
        Region::new(
            layout::ROM2.base + u64::from(self.extent.offset),
            self.extent.size.into(),
        )
    }
}

/// The anchor of this boot: this image's own, or the one RO passed on.
pub(crate) fn anchor(own: impl FnOnce() -> FlashAnchor) -> FlashAnchor {
    if psp_reset::slot_handoff().is_none() {
        return own();
    }
    let mut bytes = [0; ANCHOR_SIZE];
    super::read_phys(ANCHOR_AT, &mut bytes);
    FlashAnchor::parse(&bytes)
        .filter(|anchor| anchor.slot_count.get() != 0)
        .or_halt("slot flash anchor")
}

/// The region this boot runs from. RO does not return if a slot boots.
/// `ro_ffs` is RO's FFS in the CPU view.
pub(crate) fn resolve(
    slots: &Slots,
    anchor: &FlashAnchor,
    page: u8,
    timer: Tsc,
    ro_ffs: Region,
) -> BootRegion {
    let window = slots.window(page);
    if let Some(address) = psp_reset::slot_handoff() {
        // APs fetch the new image with their caches off.
        // SAFETY: ring 0, the BSP alone, everything cached is RAM.
        unsafe { fstart_arch::x86::writeback_invalidate_caches() };
        if address.get() != SLOT_HANDOFF.base {
            fail("slot handoff address");
        }
        // SAFETY: RO wrote it there; nothing of this stage is linked there.
        let handoff = unsafe { ActiveSlotHandoff::read_from_addr(SLOT_HANDOFF.base) };
        let region = handoff
            .and_then(|h| {
                BootRegion::from_rw_handoff(h, slots.layout, window.base, slots.extent.size)
            })
            .or_halt("slot handoff");
        let locator = LocatorBlock {
            root_size: (ROOT_SIZE as u32).into(),
            total_image_size: (region.ffs.size as u32).into(),
            ..LocatorBlock::placeholder()
        };
        // SAFETY: the BSP alone, before any media service; the handoff and
        // the size come from RO.
        unsafe { fstart_stage::anchor::install_locator(locator, region.ffs.size) }
            .or_halt("slot locator");
        fstart_log::info!("sp3: running from {}", region.label());
        return region;
    }

    let trust = fstart_stage::anchor::trust().or_halt("trust policy");
    let probe = super::flash_slice(ro_ffs.base, 64);
    // SAFETY: the FCH decodes SPI100 at its fixed base and nothing else uses
    // it this early; RO runs from DRAM.
    // RO writes the slots' state, never a slot.
    let state = Extent {
        offset: slots.extent.offset,
        size: 2 * SECTOR_SIZE as u32,
    };
    let mut flash = unsafe {
        Flash::new(
            timer,
            Sharing::Exclusive,
            state,
            anchor.ffs_offset.get(),
            probe,
        )
    }
    .or_halt("SPI100");
    // SAFETY: ROM2 shows these bytes for the whole boot.
    let media = unsafe { MemoryMapped::from_raw_addr(window.base, window.size as usize) };
    let policy = RoPolicy {
        flash_capacity: slots.extent.size,
        provisioned: false,
        tpm: TpmFloorPolicy::Disabled,
        rollback_nv_index: 0,
        stage: STAGE,
        ro_below_floor: Default::default(),
    };
    if fstart_stage::heap_started() {
        fail("slot workspace in use");
    }
    // SAFETY: SLOT_WORKSPACE lies above BSS and in the heap, which is unused.
    let workspace = unsafe {
        core::slice::from_raw_parts_mut(
            SLOT_WORKSPACE.base as *mut u8,
            SLOT_WORKSPACE.size as usize,
        )
    };
    let boot = ro::run(
        "sp3 ro",
        slots.layout,
        &trust,
        trust.minimum_security_version.get(),
        &policy,
        &mut flash,
        &media,
        None::<&mut fstart_driver_tpm::tis::Tis<fstart_arch::x86::Udelay>>,
        &mut |slot, stage, _| {
            fstart_stage::boot::load_bootstrap_into(
                slot,
                stage,
                workspace,
                const { fstart_stage::boot::codec(crate::compression::STAGE) },
                &fstart_stage::boot::Measurement::NONE,
            )?;
            Ok(stage.loaded_size)
        },
    )
    .unwrap_or_else(|halt| fail(halt.reason()));
    match boot {
        RoBoot::Ro(recovery) => BootRegion::recovery(
            Range::new(ro_ffs.base, ro_ffs.size),
            recovery.handoff(slots.layout),
            recovery.reason,
        ),
        RoBoot::Rw(rw) => {
            fstart_log::info!("sp3 ro: entering slot {}", rw.slot.name());
            fstart_log::flush();
            // SAFETY: the layout keeps the handoff, the trampoline and the
            // workspace apart from each other, the image and the stack; all
            // are identity-mapped RAM.
            unsafe {
                rw.handoff(slots.layout).write_to_addr(SLOT_HANDOFF.base);
                core::ptr::copy_nonoverlapping(
                    anchor.as_bytes().as_ptr(),
                    ANCHOR_AT as *mut u8,
                    ANCHOR_SIZE,
                );
                prolog::load_and_jump_from(
                    SLOT_TRAMPOLINE.base,
                    RESET.destination,
                    SLOT_WORKSPACE.base,
                    rw.stage,
                    SLOT_HANDOFF.base,
                )
            }
        }
    }
}

/// The signed root of the slot this boot runs from, if it runs from one:
/// the one RO authenticated.
pub(crate) fn root(region: &BootRegion) -> Option<[u8; ROOT_SIZE]> {
    use fstart_stage::boot::{Digest, Sha256};

    region.rw_slot()?;
    let handoff = region.handoff()?;
    let mut root = [0; ROOT_SIZE];
    super::read_phys(region.ffs.base, &mut root);
    if Sha256::digest(&root) != handoff.root_digest {
        fail("slot root is not the one RO checked");
    }
    Some(root)
}

/// The update writer of this boot, kept for good: the payload does not
/// return. The lock covers the whole part; [`crate::smm::store`] still
/// writes the settings.
#[cfg(feature = "payload-uefi")]
pub(crate) fn updater(
    booted: &Booted,
    ctx: &super::Ctx<'_>,
) -> &'static mut dyn fstart_payload::crabefi::CapsuleBackend {
    extern crate alloc;

    let Booted { slots, region } = booted;
    let fch = crate::silicon::hw::primary_fch(ctx.soc.timer);
    let locked = fstart_driver_amd::fch::spi::writes_locked(&fch);
    let probe = super::flash_slice(ctx.ffs.base, 64);
    // SAFETY: as for the settings store. CrabEFI uses the two one at a time.
    let flash = unsafe {
        Flash::new(
            ctx.soc.timer,
            Sharing::Exclusive,
            slots.extent,
            ctx.ffs_offset,
            probe,
        )
    }
    .or_halt("SPI100 for updates");
    let updater = fstart_payload::SlotFlash {
        flash,
        capacity: slots.extent.size,
        stage: STAGE,
        lock: move |flash: &mut Flash<Tsc>| {
            flash.lock(&fch)?;
            fstart_log::info!("sp3: flash locked");
            Ok(())
        },
        locked: locked.then_some(|| fstart_arch::x86::boot::system_reset(true)),
    }
    .updater(region.update_context(None));
    alloc::boxed::Box::leak(alloc::boxed::Box::new(updater))
}
