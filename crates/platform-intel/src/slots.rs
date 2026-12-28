// SPDX-License-Identifier: MIT OR Apache-2.0
//! RO/A/B on Intel: what the shared choice of a slot
//! ([`fstart_stage::slot::prolog`]) has to know of these boards. A slot has a
//! bootblock, which RO maps in place before DRAM init, and that one's postcar
//! and ramstage.

use crate::layout::IntelBootLayout;
use crate::{IntelBoard, IntelEarlyPlatform};
use fstart_arch::x86::boot::prolog::{self, PrologConfig};
use fstart_core::layout::RegionKind;
use fstart_driver_intel::southbridge::spi::FlashExtent;
use fstart_ffs::root::{BootstrapRole, SlotContract, StageContract, StageStart};
use fstart_stage::slot::BootRegion;

/// DRAM for the jump to postcar: a page of the low scratch, after the stash.
const EXIT_PAGE: u64 = fstart_arch::x86::boot::car_teardown::POSTCAR_STASH_ADDR + 0x1000;

fn stages<B: IntelBoard>(
    config: &PrologConfig,
    geometry: IntelBootLayout<'static>,
) -> Option<SlotContract> {
    let later = |role, kind, compression| {
        let window = geometry.region(kind).ok()?;
        Some(StageContract {
            role,
            load_addr: window.base,
            capacity: window.size,
            start: StageStart::Loaded {
                compression,
                workspace: window.size,
            },
        })
    };
    let image = geometry.region(RegionKind::Image).ok()?;
    Some(SlotContract {
        entry: fstart_stage::slot::prolog::body(config, BootstrapRole::First, image.size),
        later: [
            Some(later(
                BootstrapRole::Postcar,
                RegionKind::BootstrapPostcar,
                crate::compression::POSTCAR,
            )?),
            Some(later(
                BootstrapRole::Mainstage,
                RegionKind::BootstrapMainstage,
                B::FACTS.ramstage_compression::<B::Platform>(),
            )?),
        ],
    })
}

/// The copy of the firmware this boot runs. RO does not return if a slot boots.
pub(crate) fn select<B: IntelBoard>(
    geometry: IntelBootLayout<'static>,
) -> Result<BootRegion, &'static str> {
    let config = prolog::read().ok_or("prolog configuration")?;
    let contract = stages::<B>(&config, geometry).ok_or("stage windows")?;
    // This image's MRC cache and variables must end where RO's slots start.
    let (bios, _) = geometry.firmware().map_err(|_| "BIOS window")?;
    let below = bios - config.flash_base.get() + u64::from(B::FACTS.mutable_prefix(false));
    if config.slots.count.get() != 0 && u64::from(config.slots.state.get()) < below {
        return Err("slots overlap the mutable regions");
    }
    fstart_stage::slot::prolog::select(
        "intel ro",
        |_| contract,
        |config, extent| {
            // SAFETY: RO's body on its own tables; nothing refers to the prolog
            // RAM yet.
            unsafe { prolog::walk_in_ram(config) }.map_err(|_| "page tables")?;
            let extent = FlashExtent {
                offset: extent.start,
                size: extent.end - extent.start,
                chip_size: B::FACTS.flash_size,
            };
            // SAFETY: the boot CPU in cache-as-RAM. RO is not in the extent.
            unsafe { B::Platform::slot_flash(extent) }.map_err(|_| "SPI controller")
        },
    )
}

/// Jump to postcar at `entry`, off the page tables in cache-as-RAM.
pub(crate) fn leave<B: IntelBoard>(entry: u64) -> ! {
    let Some(config) = prolog::read() else {
        fstart_arch::x86::boot::halt()
    };
    // SAFETY: the page is in the reserved low scratch, which nothing else uses
    // before the ramstage, and postcar is verified code in DRAM.
    unsafe { prolog::leave_alias(&config, EXIT_PAGE, entry) }
}
