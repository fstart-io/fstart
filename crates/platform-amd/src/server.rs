// SPDX-License-Identifier: MIT OR Apache-2.0
//! The flow's memory map and boot media for the server SoCs (SP3, SP5, SP6):
//! [`map`], from what a SoC reads of its APOB and flash ([`Machine`]).
//!
//! | POST | Step |
//! |---|---|
//! | 15 | memory map, TSEG, MTRRs |
//! | 16 | TPM: measured boot starts (`Board::DISCRETE_TPM`) |
//! | 48 | boot media (the FFS, with the microcode MP loads) |
use crate::flow::{Mapped, Soc};
use crate::layout::{Layout, Region};
use crate::media::Booted;
use crate::memory::{self, Reservation, TopOfMemory};
use fstart_amdfw_format::{HALF_SIZE, Profile, ROM2_BASE, efs::BiosDirectorySlot};
use fstart_arch::x86::cpu::msr::NativeMsr;
use fstart_core::ffs::ROOT_SIZE;
use fstart_driver_amd::apob::{self, Apob, sysmap};
use fstart_driver_amd::ccx::tsc::Tsc;
use fstart_driver_amd::fch::{FchHw, spi};
use spin::mutex::SpinMutex;

/// The x86 view of the booted flash half, which every server layout names.
const ROM2: Region = Region::new(ROM2_BASE, HALF_SIZE as u64);

/// The EFS in a flash half: its generation word tells the halves apart.
const EFS: u32 = 0x2_0000;

/// The flash half the PSP booted, as ROM2 shows it (AMD #55758 §4.1.7), with
/// the EFS a boot ROM of `profile` takes. Which half it is, only [`locate`]
/// tells.
pub(crate) fn booted(profile: Profile, bios: BiosDirectorySlot) -> Booted {
    // SAFETY: the FCH decodes ROM2 for good and nothing writes the flash
    // during boot.
    unsafe { Booted::through(ROM2, profile, bios) }
}

/// Where `booted` is in the part, for a write to it: the half whose EFS the
/// SPI100 command engine reads as ROM2 shows it. `None` unless that is one
/// half alone, and the other was read or is not there: then nothing may be
/// written. Asks the flash once a boot.
///
/// # Safety
/// BSP only, running from DRAM; nothing else uses the SPI100 command engine.
pub(crate) unsafe fn locate(fch: &impl FchHw, clock: Tsc, booted: &Booted) -> Option<u32> {
    use fstart_core::services::FlashRegion;
    use spi::flash::{ERASE_SIZE, Extent, Flash};
    static HALF: SpinMutex<Option<Option<u32>>> = SpinMutex::new(None);
    let probe = &booted.rom[EFS as usize..][..64];
    // The EFS of `half`, in the address mode that reads the one of `known`.
    let open = |half: usize, known: usize| {
        if !spi::decoded(fch) {
            return None;
        }
        let efs = Extent {
            offset: half as u32 + EFS,
            size: ERASE_SIZE,
        };
        let sharing = spi::Sharing::Exclusive;
        // SAFETY: the caller's contract, and SPI100 is decoded.
        unsafe { Flash::new(clock, sharing, efs, known as u32 + EFS, probe) }.ok()
    };
    let alike = |half, known| {
        let mut efs = [0; 64];
        open(half, known)?.read(0, &mut efs).ok()?;
        Some(efs == *probe)
    };
    let size = || open(0, 0)?.part_size().ok();
    *HALF
        .lock()
        .get_or_insert_with(|| match fstart_amdfw_format::shown_half(alike, size) {
            Ok(half) => {
                fstart_log::info!("flash: booted from {:#x}", half);
                Some(half as u32)
            }
            Err(why) => {
                fstart_log::warn!("flash: {}: nothing is written to it", why);
                None
            }
        })
}

/// The settings store `nvram` of the booted half as the payload's variable
/// storage, if [`locate`] finds the half.
///
/// # Safety
/// As [`locate`], and the command engine is the payload's from its start on. A
/// [`writer`] made later is never called at the same time, and dropped first,
/// if at all. `nvram` is reserved for EFI variables.
#[cfg(feature = "payload-uefi")]
pub(crate) unsafe fn storage(
    fch: &impl FchHw,
    clock: Tsc,
    booted: &Booted,
    nvram: Region,
) -> Option<crate::options::FlashStorage> {
    // SAFETY: the caller's contract.
    let half = unsafe { locate(fch, clock, booted) }?;
    let extent = spi::flash::Extent {
        offset: half + (nvram.base - ROM2.base) as u32,
        size: nvram.size as u32,
    };
    let (sharing, probe) = (spi::Sharing::Exclusive, &booted.rom[EFS as usize..][..64]);
    // SAFETY: the caller's contract; the extent is the store's in the half.
    unsafe { crate::options::storage(fch, clock, sharing, extent, half + EFS, probe) }
}

/// The writer of `extent`, which counts from the start of the booted half, if
/// [`locate`] finds that.
///
/// # Safety
/// As [`locate`], during each call to the writer. A [`storage`] made before may
/// exist: see there. Nothing runs from `extent`.
pub(crate) unsafe fn writer(
    fch: &impl FchHw,
    clock: Tsc,
    booted: &Booted,
    mut extent: spi::flash::Extent,
) -> Option<spi::flash::Flash<Tsc>> {
    // SAFETY: the caller's contract.
    let half = unsafe { locate(fch, clock, booted) }?;
    extent.offset += half;
    let (sharing, probe) = (spi::Sharing::Exclusive, &booted.rom[EFS as usize..][..64]);
    // SAFETY: the caller's contract; `locate` found SPI100 decoded.
    unsafe { spi::flash::Flash::new(clock, sharing, extent, half + EFS, probe) }
        .ok()
        .filter(spi::flash::Flash::writable)
}

/// What a SoC found: its DRAM, and the flash half the PSP booted.
pub(crate) struct Machine<'a> {
    pub layout: &'a Layout,
    pub apob: Apob<'static>,
    /// Where the APOB is and what the OS is told of it.
    pub apob_at: Reservation,
    /// The APOB's memory map.
    pub regions: &'a [sysmap::Region],
    pub booted: Booted,
    /// The FFS in the ROM window.
    pub ffs: Region,
    /// The signed root of the slot the FFS is, if this boot runs from one.
    pub slot_root: Option<[u8; ROOT_SIZE]>,
    /// The settings store in the ROM window.
    pub nvram: Option<Region>,
}

/// [`Soc::map`] of a server SoC: the stored console level, the memory map with
/// TSEG and the firmware's DRAM reserved, the cache plan, the TPM, then the
/// FFS.
pub(crate) fn map<S: Soc>(
    machine: Machine<'_>,
    board: &crate::board::Facts,
    msr: &NativeMsr,
    flow: S::Flow,
) -> Result<Mapped<S>, &'static str> {
    let step = |code: u8, name: &str| {
        fstart_driver_amd::fch::post_native(code);
        fstart_log::info!("{}: [{:#x}] {}", S::NAME, code, name);
    };
    let Machine {
        layout,
        apob,
        apob_at,
        regions,
        booted,
        ffs,
        ..
    } = machine;
    let nvram = machine.nvram.map(|store| {
        let start = (store.base - layout.flash.base) as usize;
        &booted.rom[start..start + store.size as usize]
    });
    let mut options = fstart_options::Report::new();
    if nvram.is_some() {
        let mut level = fstart_log::max_level();
        let knobs = &fstart_log::option::KNOBS;
        crate::options::resolve(nvram, knobs, &mut level, &mut options, |_| Ok(()));
        // SAFETY: BSP only, before MP.
        unsafe { fstart_log::set_max_level(level) };
    }
    if apob::mem::apcb_boot_info(&apob)
        .and_then(|info| info.recovery())
        .unwrap_or(false)
    {
        fstart_log::warn!("apob: APCB recovery boot");
    }

    step(0x15, "memory map");
    let (tom, tom2) = fstart_driver_amd::ccx::msr::memory_limits(msr).map_err(|_| "TOP_MEM")?;
    let avoid = [layout.early, apob_at.span];
    let tseg = memory::place_tseg(regions, tom, S::TSEG_SIZE.into(), &avoid);
    let tseg = tseg.ok_or("TSEG placement")?;
    let reservations = memory::reservations(layout.early, apob_at, tseg);
    let limits = TopOfMemory { tom, tom2 };
    let e820 = memory::build(S::NAME, regions, limits, &reservations).map_err(|_| "memory map")?;
    memory::cache_ram(regions)?;

    if board.discrete_tpm {
        step(0x16, "TPM");
        crate::tpm::start(booted.reset_image(), true)?;
        if let Some(root) = &machine.slot_root {
            crate::tpm::measure_slot(ffs.base, root);
        }
    }

    step(0x48, "boot media");
    fstart_arch::x86::boot::enable_boot_media_rom_cache();
    crate::media::mount(e820.entries(), layout, ffs).map_err(|error| error.step())?;
    Ok(Mapped {
        top_mem: tom,
        top_mem2: tom2,
        apob: Some(apob),
        tseg: tseg.base,
        e820,
        ffs: ffs.base..ffs.end(),
        nvram,
        options,
        flow,
    })
}
