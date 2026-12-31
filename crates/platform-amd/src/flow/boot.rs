// SPDX-License-Identifier: MIT OR Apache-2.0
//! The PSP starts a reset image in DRAM. Its flash anchor describes the
//! FFS window in the image the PSP chose, not a physical SPI chip select.
use crate::layout::{Layout, Region};
use fstart_amdfw_format::anchor::{ANCHOR_SIZE, FlashAnchor};
use fstart_arch::x86::psp_reset;
use fstart_core::ffs::ROOT_SIZE;
use fstart_driver_amd::{
    ccx::tsc::Tsc,
    fch::{FchHw, spi},
};
use fstart_stage::slot::ro::{BootstrapRole, StageContract, StageStart};
use fstart_stage::slot::{BootRegion, SlotExtent, SlotLayout, mapped, x86};

#[repr(transparent)]
struct AnchorSite(core::cell::UnsafeCell<FlashAnchor>);
// SAFETY: only the image builder writes this site, before the PSP loads it.
unsafe impl Sync for AnchorSite {}
static ANCHOR: AnchorSite = AnchorSite(core::cell::UnsafeCell::new(FlashAnchor::placeholder()));

fn own_anchor() -> [u8; ANCHOR_SIZE] {
    let ptr = ANCHOR.0.get().cast::<u8>();
    // SAFETY: the patched site is readable RAM. Volatile reads keep the
    // compiler from substituting the linked placeholder.
    core::array::from_fn(|i| unsafe { fstart_core::mmio::read8(ptr.add(i)) })
}

/// The physical mapping of the slot area, and its offset in the PSP image.
pub struct View {
    pub(crate) layout: Layout,
    pub(crate) area: Region,
    pub(crate) offset: u32,
}

impl View {
    pub(crate) fn rom2(layout: Layout) -> Result<Self, &'static str> {
        let area = layout.ffs.ok_or("FFS window")?;
        let offset = u32::try_from(area.base - layout.flash.base).map_err(|_| "FFS offset")?;
        Ok(Self {
            layout,
            area,
            offset,
        })
    }
}

pub type Writer = spi::flash::Flash<Tsc>;

struct Update {
    extent: spi::Extent,
    probe: u32,
}

pub struct Boot {
    pub(crate) flash: Region,
    pub(crate) region: BootRegion,
    root: Option<[u8; ROOT_SIZE]>,
    update: Option<Update>,
}

impl Boot {
    pub(super) fn enter(label: &str, view: View) -> Result<Self, &'static str> {
        let View {
            layout,
            area,
            offset,
        } = view;
        let received = psp_reset::slot_handoff();
        if received.is_none() {
            fstart_stage::anchor::initial_stage();
        }
        let handoff = layout.pages().end();
        // SAFETY: the reset layout reserves two pages after the page tables.
        // The BSP is the first reader, before the heap or any AP starts.
        let bytes = unsafe { x86::read_anchor(received, handoff, own_anchor) }?;
        if received.is_none() && FlashAnchor::unpatched(&bytes) {
            return Ok(Self {
                flash: layout.flash,
                region: BootRegion::plain(layout.ffs.ok_or("FFS window")?.into()),
                root: None,
                update: None,
            });
        }
        let anchor = FlashAnchor::parse(&bytes).ok_or("flash anchor")?;
        if received.is_none() {
            // RO needs the CMOS ports before the normal pre-console FCH setup.
            // SAFETY: BSP only, before any driver owns the PM index ports or
            // the identity-mapped, uncached primary ACPI MMIO window.
            use fstart_driver_amd::{fch::acpimmio, window::Mmio};
            let acpi = unsafe {
                acpimmio::enable_acpimmio();
                Mmio::new(acpimmio::BASE as usize)
            };
            acpimmio::enable_legacy_decode(&acpi);
        }
        let capacity = anchor
            .ffs_offset
            .get()
            .checked_sub(offset)
            .ok_or("RO offset")?;
        let ro = Region::new(
            area.base + u64::from(capacity),
            anchor.ffs_size.get().into(),
        );
        if anchor.slot_start.get() != offset || !area.contains(&ro) {
            return Err("slots outside the firmware window");
        }
        // Restrict both the mapped media and the eventual writer to the slots.
        let size = anchor.slot_size.get();
        let slot_a = SlotExtent { offset: 0, size };
        let slots = match anchor.slot_count.get() {
            1 => SlotLayout::RoA { slot_a },
            2 => SlotLayout::RoAB {
                slot_a,
                slot_b: SlotExtent { offset: size, size },
            },
            _ => return Err("slot count"),
        };
        let workspace = layout.workspace();
        let stage = StageContract {
            role: BootstrapRole::Mainstage,
            load_addr: layout.image.base,
            capacity: layout.image.size,
            start: StageStart::Loaded {
                compression: crate::compression::STAGE,
                workspace: workspace.size,
            },
        };
        let input = x86::Loaded {
            rollback: mapped::Rollback::Disabled,
            ro_ffs: ro.into(),
            flash_base: area.base,
            layout: slots,
            capacity,
            stage,
            workspace: workspace.into(),
            handoff,
            trampoline: handoff + 0x1000,
            received,
            anchor: &bytes,
            codec: const { fstart_stage::boot::codec(crate::compression::STAGE) },
        };
        // SAFETY: `Layout::check` separates both pages, stack, data and image.
        // Only the BSP is running, before the heap borrows the workspace.
        // The mapped window remains readable throughout the boot.
        let region = unsafe { x86::loaded(label, input, &fstart_driver_rtc::Cmos) }?;
        // SAFETY: the active FFS is in the same permanent flash mapping.
        let root = unsafe { mapped::checked_root(&region) }?;
        let extent = spi::Extent {
            offset,
            size: capacity,
        };
        let probe = offset + (region.ffs.base - area.base) as u32;
        Ok(Self {
            flash: layout.flash,
            region,
            root,
            update: Some(Update { extent, probe }),
        })
    }

    pub(crate) fn ffs(&self) -> Region {
        Region::new(self.region.ffs.base, self.region.ffs.size)
    }

    pub(crate) fn measure_root(&self) {
        if let Some(root) = &self.root {
            crate::tpm::measure_slot(self.region.ffs.base, root);
        }
    }

    pub(crate) fn extent(&self) -> Option<spi::Extent> {
        Some(self.update.as_ref()?.extent)
    }

    /// # Safety
    /// BSP only, after boot services stop using SPI100. `sharing` must
    /// account for any use of the engine by SMM.
    pub(crate) unsafe fn writer(
        &self,
        fch: &impl FchHw,
        clock: Tsc,
        sharing: spi::Sharing,
    ) -> Option<Writer> {
        let update = self.update.as_ref()?;
        if self.region.ffs.size < 64 || !spi::decoded(fch) {
            return None;
        }
        // SAFETY: the probe is in the active FFS header, outside the marks.
        let probe = unsafe { Region::new(self.region.ffs.base, 64).as_slice() };
        // SAFETY: as above; SPI100 is decoded.
        unsafe { Writer::new(clock, sharing, update.extent, update.probe, probe) }
            .ok()
            .filter(Writer::writable)
    }

    pub(super) fn launch(&self, handoff: fstart_payload::Handoff<'_>, writer: Option<Writer>) -> ! {
        use fstart_core::services::ServiceError;
        use fstart_payload::slots::{self, Authority};
        // A writable SPI100 does not establish a hardware RO lock.
        let slots = match self.update.as_ref().and(writer) {
            Some(flash) => Authority::confirm_only(
                slots::Writer {
                    flash,
                    lock: |_| Ok(()),
                },
                self.region,
                ServiceError::NotSupported,
            ),
            None => Authority::unavailable(self.region, ServiceError::NoDevice),
        };
        slots.boot(handoff, fstart_driver_rtc::Cmos)
    }
}
