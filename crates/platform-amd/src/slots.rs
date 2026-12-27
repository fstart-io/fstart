// SPDX-License-Identifier: MIT OR Apache-2.0
//! An RO/A or RO/A/B flash, for every SoC: which copy of the firmware this
//! boot runs, and what it gives the payload to update the others.
//!
//! Every copy is the same reset image. The PSP starts RO's, which picks a
//! slot ([`fstart_stage::slot::ro`]), decodes the slot's stage, copies it
//! over itself and enters it. Without a bootable slot RO goes on as the
//! recovery firmware. Offsets count from the slots' state, so neither the
//! flash driver nor the slot code reaches the PSP's part of the flash.
//!
//! A SoC calls [`resolve`] where it finds its FFS. If the build and the SoC
//! can lock the flash, the result has an [`Update`], which the SoC returns
//! from [`crate::flow::Soc::update`]. The flow then parks the APs where SMIs
//! reach them, gives the OS the reset that keeps the RAM, and the payload the
//! update writer, which locks the flash.

use crate::board::{OsReset, Updates};
use crate::layout::{Layout, Region, SlotRam};
use fstart_amdfw_format::anchor::{ANCHOR_SIZE, FlashAnchor};
use fstart_arch::x86::{boot::prolog, psp_reset};
use fstart_core::description::Range;
use fstart_core::ffs::locator::{LocatorBlock, ROOT_SIZE};
use fstart_core::services::MemoryMapped;
use fstart_driver_amd::ccx::tsc::Tsc;
use fstart_driver_amd::fch::spi::{Extent, Sharing, flash::Flash};
use fstart_stage::slot::ro::{
    BootstrapRole, RoPolicy, RwBoot, SlotContract, SlotView, StageContract, StageStart,
};
use fstart_stage::slot::{ActiveSlotHandoff, BootRegion, SECTOR_SIZE, SlotLayout};
use zerocopy::IntoBytes;

/// The flash anchor patch site: where the FFS and the slots are, filled in by
/// the image builder (`halved_flash::patch_reset_image`). Only an image that
/// calls [`anchor`] has it.
#[repr(transparent)]
struct AnchorSite(core::cell::UnsafeCell<FlashAnchor>);

// SAFETY: only the image builder writes it; the reset image only reads.
unsafe impl Sync for AnchorSite {}

static FLASH_ANCHOR: AnchorSite =
    AnchorSite(core::cell::UnsafeCell::new(FlashAnchor::placeholder()));

/// The anchor follows the handoff in its page.
const ANCHOR_AT: u64 = size_of::<ActiveSlotHandoff>() as u64;
const _: () = assert!(ANCHOR_AT + ANCHOR_SIZE as u64 <= SlotRam::PAGE);

/// What a boot of a flash with slots runs from.
pub(crate) struct Booted {
    pub region: BootRegion,
    /// The flash offset of the FFS in `region`.
    pub ffs_offset: u32,
    /// If this boot locks the flash.
    pub update: Option<Update>,
}

/// The slots to update, on a boot that locks the flash. Only [`resolve`]
/// makes one, and none in a build whose payload does not lock.
#[cfg_attr(
    not(feature = "payload-uefi"),
    expect(dead_code, reason = "only the UEFI payload updates the slots")
)]
pub struct Update {
    region: BootRegion,
    ffs_offset: u32,
    /// The flash from the slots' state up to RO's FFS.
    extent: Extent,
    stage: StageContract,
    ram: SlotRam,
    reset: OsReset,
    full_reset: fn() -> !,
}

/// The anchor of this boot: this image's own, or the one RO passed on.
pub(crate) fn anchor(layout: &Layout) -> Result<FlashAnchor, &'static str> {
    let handed_on = psp_reset::slot_handoff().is_some();
    let at = if handed_on {
        layout.slots.ok_or("slot RAM")?.handoff().base + ANCHOR_AT
    } else {
        FLASH_ANCHOR.0.get() as u64
    };
    let mut bytes = [0; ANCHOR_SIZE];
    for (byte, at) in bytes.iter_mut().zip(at..) {
        // Volatile, so the linked placeholder is not folded into the code.
        // SAFETY: this image's own anchor, or RO's in the page the layout
        // reserves for it. Both are identity-mapped RAM.
        *byte = unsafe { fstart_core::mmio::read8(at as *const u8) };
    }
    FlashAnchor::parse(&bytes)
        .filter(|anchor| !handed_on || anchor.slots.count.get() != 0)
        .ok_or("flash anchor")
}

/// What this boot runs from, or `None` on a flash without slots. RO does not
/// return if a slot boots. `rom` shows the 16 MiB with the slots, if a window
/// does. `ro_ffs` is RO's FFS in the CPU view. `updates`: the board has them,
/// with these resets ([`crate::board::Facts::updates`]).
pub(crate) fn resolve(
    label: &str,
    anchor: &FlashAnchor,
    layout: &Layout,
    rom: Option<Region>,
    timer: Tsc,
    ro_ffs: Region,
    updates: Option<Updates>,
) -> Result<Option<Booted>, &'static str> {
    let Some(slots) = SlotLayout::of(&anchor.slots) else {
        return Ok(None);
    };
    let state = anchor.slots.state.get();
    let mut ffs_offset = anchor.ffs_offset.get();
    let extent = Extent {
        offset: state,
        size: ffs_offset.checked_sub(state).ok_or("slot layout")?,
    };
    slots.validate(extent.size).map_err(|_| "slot layout")?;
    let ram = layout.slots.ok_or("slot RAM")?;
    const OUTSIDE: &str = "slots outside the ROM window";
    let rom = rom.ok_or(OUTSIDE)?;
    // The window shows the 16 MiB of the part that all of it lies in.
    let shown = Region::new(
        rom.base + u64::from(state) % fstart_amdfw_format::HALF_SIZE as u64,
        extent.size.into(),
    );
    if !rom.contains(&shown) {
        return Err(OUTSIDE);
    }
    let base = shown.base;
    // SAFETY: the ROM window shows all of it for the whole boot.
    let media = unsafe { MemoryMapped::from_raw_addr(base, extent.size as usize) };
    // The stage of a slot: this reset image, at the same address.
    let stage = StageContract {
        role: BootstrapRole::Mainstage,
        load_addr: layout.image.base,
        capacity: layout.image.size,
        start: StageStart::Loaded {
            compression: crate::compression::STAGE,
            workspace: ram.workspace.size,
        },
    };
    let page = ram.handoff().base;
    let handoff = match psp_reset::slot_handoff() {
        None => None,
        Some(address) => {
            // APs fetch the new image with their caches off.
            // SAFETY: ring 0, the BSP alone, everything cached is RAM.
            unsafe { fstart_arch::x86::writeback_invalidate_caches() };
            if address.get() != page {
                return Err("slot handoff address");
            }
            // SAFETY: RO wrote it to this page, which the layout reserves.
            let handoff = unsafe { ActiveSlotHandoff::read_from_addr(page) };
            Some(handoff.ok_or("slot handoff")?)
        }
    };
    let open = || {
        if fstart_stage::heap_started() {
            return Err("slot workspace in use");
        }
        // RO writes the slots' state, never a slot.
        let state = Extent {
            size: 2 * SECTOR_SIZE as u32,
            ..extent
        };
        let probe = probe(ro_ffs)?;
        // SAFETY: the FCH decodes SPI100 at its fixed base and nothing else
        // uses it this early; RO runs from DRAM.
        unsafe { Flash::new(timer, Sharing::Exclusive, state, ffs_offset, probe) }
            .map_err(|_| "SPI100")
    };
    let enter = |rw: &RwBoot<u64>| {
        // SAFETY: the page the layout reserves for the handoff, apart from
        // the image, BSS, the stack and the workspace.
        unsafe { rw.handoff(slots).write_to_addr(page) };
        // SAFETY: as above; the anchor fits behind the handoff.
        unsafe {
            core::ptr::copy_nonoverlapping(
                anchor.as_bytes().as_ptr(),
                (page + ANCHOR_AT) as *mut u8,
                ANCHOR_SIZE,
            )
        };
        // SAFETY: the workspace holds the verified stage for `load_addr`. The
        // layout keeps it, the image, the handoff and the trampoline's page
        // apart from each other and from the stage's BSS and stack.
        unsafe {
            prolog::load_and_jump_from(
                ram.trampoline().base,
                stage.load_addr,
                ram.workspace.base,
                rw.stage,
                page,
            )
        }
    };
    let region = fstart_stage::slot::ro::resolve(
        label,
        &SlotView {
            layout: slots,
            media: &media,
            base,
            ro_ffs: Range::new(ro_ffs.base, ro_ffs.size),
        },
        handoff,
        fstart_stage::anchor::trust().as_ref(),
        &RoPolicy::without_tpm(SlotContract::single(stage)),
        open,
        None::<&mut fstart_driver_tpm::tis::Tis<fstart_arch::x86::Udelay>>,
        &mut |slot, stage, _| {
            // SAFETY: identity-mapped RAM above BSS that only the heap shares,
            // and `open` found that unused. One call uses it at a time.
            let workspace = unsafe {
                core::slice::from_raw_parts_mut(
                    ram.workspace.base as *mut u8,
                    ram.workspace.size as usize,
                )
            };
            fstart_stage::boot::load_bootstrap_into(
                slot,
                stage,
                workspace,
                const { fstart_stage::boot::codec(crate::compression::STAGE) },
                &fstart_stage::boot::Measurement::NONE,
            )?;
            Ok(stage.loaded_size)
        },
        enter,
    )?;
    if let Some(slot) = (region.rw_slot()).and_then(|slot| slots.extent(slot.as_slot())) {
        ffs_offset = state + slot.offset;
        let locator = LocatorBlock {
            root_size: (ROOT_SIZE as u32).into(),
            total_image_size: slot.size.into(),
            ..LocatorBlock::placeholder()
        };
        // SAFETY: the BSP alone, before any media service; the handoff and
        // the size come from RO.
        unsafe { fstart_stage::anchor::install_locator(locator, region.ffs.size) }
            .map_err(|_| "slot locator")?;
    }
    Ok(Some(Booted {
        region,
        ffs_offset,
        update: updates.filter(|_| cfg!(feature = "payload-uefi")).map(
            |Updates { reset, full_reset }| Update {
                region,
                ffs_offset,
                extent,
                stage,
                ram,
                reset,
                full_reset,
            },
        ),
    }))
}

/// What [`mount`] needs of a SoC whose layout names the FFS's ROM window.
pub(crate) struct Source<'a> {
    /// The SoC's name, also in the log.
    pub soc: &'static str,
    pub layout: &'a Layout,
    /// The flash copy of the image the PSP started, for the TPM.
    pub reset_image: Option<&'static [u8]>,
    pub server: bool,
}

/// Choose the slot, measure RO's image and the slot, and mount the FFS this
/// boot runs from. RO does not return if a slot boots.
pub(crate) fn mount(
    source: &Source<'_>,
    board: &crate::board::Facts,
    e820: &fstart_core::services::memory_detect::E820State,
    timer: Tsc,
) -> Result<(Region, Option<Update>), &'static str> {
    use fstart_core::services::memory_detect::E820Kind;
    let &Source {
        soc,
        layout,
        reset_image,
        server,
    } = source;
    let window = layout.ffs.ok_or("boot media")?;
    let anchor = anchor(layout)?;
    let offset = u64::from(anchor.ffs_offset.get()) % fstart_amdfw_format::HALF_SIZE as u64;
    let start = layout.flash.base + offset;
    if !(window.base..window.end()).contains(&start) {
        return Err("FFS outside its window");
    }
    let ro_ffs = Region::new(start, window.end() - start);
    if anchor.slots.count.get() != 0 {
        let work = layout.slots.ok_or("slot RAM")?.workspace;
        let ram = e820.entries().iter().any(|entry| {
            entry.kind == E820Kind::Ram as u32
                && Region::new(entry.addr, entry.size).contains(&work)
        });
        if !ram && !layout.early.contains(&work) {
            return Err("slot workspace is not RAM");
        }
    }
    let updates = crate::board::SocId::from_name(soc).and_then(|soc| board.updates(soc));
    let booted = resolve(
        soc,
        &anchor,
        layout,
        Some(layout.flash),
        timer,
        ro_ffs,
        updates,
    )?;
    if let Some(booted) = &booted {
        fstart_log::info!("{}: running from {}", soc, booted.region.label());
        if booted.update.is_none() {
            fstart_log::warn!(
                "{}: no updates on this board, the flash stays unlocked",
                soc
            );
        }
    }
    let ffs = booted.as_ref().map_or(ro_ffs, Booted::ffs);
    if board.discrete_tpm {
        crate::tpm::start(reset_image, server)?;
        if let Some(root) = booted.as_ref().map(Booted::root).transpose()?.flatten() {
            crate::tpm::measure_slot(ffs.base, &root);
        }
    }
    fstart_arch::x86::boot::enable_boot_media_rom_cache();
    crate::media::mount(e820.entries(), layout, ffs).map_err(|error| error.step())?;
    let update = booted.and_then(|booted| booted.update);
    if let Some(update) = &update
        && update.reset == OsReset::EndsLock
    {
        uncache(update.ram.variables)?;
    }
    Ok((ffs, update))
}

/// Keep `region` out of the caches, also under the OS: a reset that ends the
/// lock drops dirty lines. The APs copy the BSP's MTRRs later.
fn uncache(region: Region) -> Result<(), &'static str> {
    use fstart_arch::x86::mtrr;
    const UNCACHED: u64 = 0;
    // SAFETY: ring 0 on a CPU with MTRRs.
    let index = (0..unsafe { mtrr::variable_count() })
        .find(|&index| !mtrr::is_valid_mask(unsafe { mtrr::read_variable(index) }.1))
        .ok_or("no MTRR for the OS's variables")?;
    // SAFETY: the BSP alone, before MP. The layout aligns the region to its
    // power-of-two size and reserves it.
    unsafe {
        fstart_arch::x86::writeback_invalidate_caches();
        mtrr::disable_cache();
        mtrr::set_variable(index, region.base, region.size, UNCACHED);
        mtrr::enable_cache();
    }
    Ok(())
}

/// What the command engine has to read as the ROM window shows it.
fn probe(ffs: Region) -> Result<&'static [u8], &'static str> {
    const SIZE: u64 = 64;
    if ffs.size < SIZE {
        return Err("FFS size");
    }
    // SAFETY: an FFS in the ROM window, which nothing writes during boot.
    Ok(unsafe { Region::new(ffs.base, SIZE).as_slice() })
}

impl Booted {
    pub(crate) fn ffs(&self) -> Region {
        Region::new(self.region.ffs.base, self.region.ffs.size)
    }

    /// The signed root of the slot this boot runs from, if it runs from one:
    /// the one RO authenticated.
    pub(crate) fn root(&self) -> Result<Option<[u8; ROOT_SIZE]>, &'static str> {
        use fstart_stage::boot::{Digest, Sha256};

        let (Some(_), Some(handoff)) = (self.region.rw_slot(), self.region.handoff()) else {
            return Ok(None);
        };
        let root = Region::new(self.region.ffs.base, ROOT_SIZE as u64);
        // SAFETY: the slot in the ROM window.
        let root: [u8; ROOT_SIZE] = unsafe { root.as_slice() }
            .try_into()
            .map_err(|_| "slot root")?;
        if Sha256::digest(&root) != handoff.root_digest {
            return Err("slot root is not the one RO checked");
        }
        Ok(Some(root))
    }
}

impl Update {
    /// The page of the request to the SMM handler to write the settings
    /// (`crate::smm::store`): reserved, identity-mapped RAM. `None` if the
    /// OS's reset ends the lock: the boot after it writes them itself.
    pub(crate) fn store_request(&self) -> Option<u64> {
        matches!(self.reset, OsReset::KeepsLock).then(|| self.ram.store_request().base)
    }

    /// The OS's reset, for the FADT.
    #[cfg(feature = "payload-uefi")]
    pub(crate) fn reset_reg(&self) -> fstart_acpi::platform::ResetReg {
        fstart_acpi::platform::ResetReg::Io {
            port: fstart_payload::OsReset::PORT,
            value: self.payload_reset(false).value(),
        }
    }

    #[cfg(feature = "payload-uefi")]
    const fn payload_reset(&self, locked: bool) -> fstart_payload::OsReset {
        match self.reset {
            OsReset::EndsLock => fstart_payload::OsReset::EndsLock,
            OsReset::KeepsLock => fstart_payload::OsReset::KeepsLock { locked },
        }
    }

    /// Give the payload the update writer. It locks the whole part before
    /// external code runs. If the OS's reset keeps the lock, that reset starts
    /// the running slot again, `crate::smm::store` writes the settings, and
    /// the writer ends that boot with a full reset.
    #[cfg(feature = "payload-uefi")]
    pub(crate) fn hand_off(
        &self,
        soc: &'static str,
        timer: Tsc,
        handoff: &mut fstart_payload::Handoff<'_>,
    ) -> Result<(), &'static str> {
        if let Some(request) = self.store_request() {
            // SAFETY: the page the layout reserves for this.
            let request = unsafe { crate::smm::store::request(request) };
            crate::smm::store::open(request, timer);
        }
        let fch = crate::silicon::hw::primary_fch(timer);
        let locked = fstart_driver_amd::fch::spi::writes_locked(&fch);
        let ffs = self.region.ffs;
        let probe = probe(Region::new(ffs.base, ffs.size))?;
        // SAFETY: the FCH decodes SPI100 at its fixed base and this stage
        // runs from DRAM. CrabEFI uses this and the settings store one at
        // a time.
        let flash = unsafe {
            Flash::new(
                timer,
                Sharing::Exclusive,
                self.extent,
                self.ffs_offset,
                probe,
            )
        }
        .map_err(|_| "SPI100 for updates")?;
        fstart_payload::SlotFlash {
            flash,
            capacity: self.extent.size,
            stages: SlotContract::single(self.stage),
            lock: move |flash: &mut Flash<Tsc>| {
                flash.lock(&fch)?;
                fstart_log::info!("{}: flash locked", soc);
                Ok(())
            },
            reset: self.payload_reset(locked),
            full_reset: self.full_reset,
        }
        .hand_off(
            &self.region,
            fstart_payload::Range::new(self.ram.variables.base, self.ram.variables.size),
            &mut handoff.uefi,
        );
        Ok(())
    }
}
