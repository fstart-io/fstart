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
use fstart_driver_amd::fch::{FchHw, rom3};

/// The x86 view of the booted flash half, which every server layout names.
const ROM2: Region = Region::new(ROM2_BASE, HALF_SIZE as u64);

/// The flash half the PSP booted: the 16 MiB page ROM2 shows
/// (AMD #55758 §4.1.7), with the EFS a boot ROM of `profile` takes.
pub(crate) fn booted(fch: &impl FchHw, profile: Profile, bios: BiosDirectorySlot) -> Booted {
    let offset = u32::from(rom3::rom_page(fch)) * rom3::PAGE_SIZE;
    // SAFETY: the FCH decodes ROM2 for good and nothing writes the flash
    // during boot.
    unsafe { Booted::through(ROM2, offset, profile, bios) }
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
