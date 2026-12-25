// SPDX-License-Identifier: MIT OR Apache-2.0
//! The boot flash the vendor's PSP firmware is in: what the PSP keeps
//! there, and its lock.
#[cfg(all(feature = "bundle", target_os = "none"))]
use super::layout::{LAYOUT, NVRAM};
use crate::smm::PspNv;
#[cfg(all(feature = "bundle", target_os = "none"))]
use fstart_driver_amd::fch::spi::protect::Range;
use fstart_driver_amd::{ccx::tsc::Tsc, fch::FchHw};

use fstart_options::{Kind, Knob, Meta, OptionSet};

/// What the user may change in the payload's settings menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// Only SMM writes the boot flash once the OS runs. Off, the OS can
    /// update the firmware, and so can whoever controls the OS.
    pub lock_flash: bool,
}

pub static OPTIONS: OptionSet<Options> = OptionSet {
    knobs: &[Knob::new(
        Meta {
            key: "lock_flash",
            form: "Security",
            label: "Lock the firmware flash",
            help: "Keep the OS from writing the firmware flash. Turn off to update the firmware from the OS.",
            kind: Kind::Bool,
        },
        |options| options.lock_flash as u32,
        |options, value| options.lock_flash = value != 0,
    )],
    board: Options { lock_flash: true },
};

/// The FCH has no semaphores for its SPI engine that MSI's firmware would
/// use on these SoCs, so the PSP's requests wait for the stage.
#[cfg(all(feature = "bundle", target_os = "none"))]
pub(super) const SHARING: fstart_driver_amd::fch::spi::Sharing =
    fstart_driver_amd::fch::spi::Sharing::Deferred;

#[cfg(all(feature = "bundle", target_os = "none"))]
const DIRECTORY: fstart_amdfw_format::efs::BiosDirectorySlot =
    <super::Matisse as crate::noncar::DieSoc>::BIOS_DIRECTORY;

/// The combo entry of the client I/O die's PSP.
#[cfg(all(feature = "bundle", target_os = "none"))]
const PSP_ID: u32 = 0xbc0b_0500;

/// The boot flash below 4 GiB.
#[cfg(all(feature = "bundle", target_os = "none"))]
fn rom() -> &'static [u8] {
    // SAFETY: the FCH decodes the ROM window; read only.
    unsafe { LAYOUT.flash.as_slice() }
}

/// The reset image where the PSP found it.
#[cfg(all(feature = "bundle", target_os = "none"))]
pub(super) fn reset_image() -> Option<&'static [u8]> {
    crate::media::reset_image(rom(), DIRECTORY)
}

/// The PSP's non-volatile region, for the SMM handler. The directories of
/// all CPU families name the same one.
#[cfg(all(feature = "bundle", target_os = "none"))]
pub(super) fn psp_nv(name: &str, fch: &impl FchHw, clock: Tsc) -> Option<PspNv> {
    use fstart_amdfw_format::{Flash, Profile, ROM2_BASE};
    let profile = Profile {
        psp_id: Some(PSP_ID),
        ..Profile::for_slot(DIRECTORY)
    };
    let flash = Flash::region(rom(), 0, ROM2_BASE, profile);
    let Ok(directories) = flash.psp_directories() else {
        fstart_log::warn!("{}: no PSP directory: no flash for the PSP", name);
        return None;
    };
    let regions = crate::smm::nv::regions(0, &directories);
    let ffs = (LAYOUT.ffs?.base - LAYOUT.flash.base) as usize;
    let probe = (ffs as u32, rom().get(ffs..ffs + 64)?);
    PspNv::probe(name, fch, clock, SHARING, regions, probe)
}

/// The host has no flash.
#[cfg(not(all(feature = "bundle", target_os = "none")))]
pub(super) fn psp_nv(_: &str, _: &impl FchHw, _: Tsc) -> Option<PspNv> {
    None
}

/// Write protect the flash and lock that, but for `open`: the function
/// protects it before the OS.
#[cfg(all(feature = "bundle", target_os = "none"))]
pub(super) fn lock(
    fch: &impl FchHw,
    open: Option<crate::layout::Region>,
) -> Result<Option<fn()>, &'static str> {
    use fstart_driver_amd::fch::spi::protect;
    let protected = match open {
        // The variable store is the only region the payload writes.
        Some(open) if open == NVRAM => &BESIDE_NVRAM[..],
        Some(_) => return Err("open flash region"),
        None => &[WHOLE][..],
    };
    protect::protect(fch, protected)?;
    if open.is_none() {
        protect::close(fch, WHOLE)?;
        fstart_log::info!("flash: locked");
        return Ok(None);
    }
    fstart_log::info!("flash: locked but for the settings");
    Ok(Some(close))
}

/// The flash below 4 GiB, and its parts beside the variable store.
#[cfg(all(feature = "bundle", target_os = "none"))]
const WHOLE: Range = range(LAYOUT.flash.base, LAYOUT.flash.end());
#[cfg(all(feature = "bundle", target_os = "none"))]
const BESIDE_NVRAM: [Range; 2] = [
    range(LAYOUT.flash.base, NVRAM.base),
    range(NVRAM.end(), LAYOUT.flash.end()),
];

#[cfg(all(feature = "bundle", target_os = "none"))]
const fn range(start: u64, end: u64) -> Range {
    match Range::new(start as u32, (end - start) as u32) {
        Some(range) => range,
        None => panic!("a ROM protect range takes 64 KiB units"),
    }
}

/// Protect the variable store too, the last thing before the OS.
#[cfg(all(feature = "bundle", target_os = "none"))]
fn close() {
    // SAFETY: the payload is done with the FCH and its flash.
    let fch =
        unsafe { fstart_driver_amd::fch::Native::new(Tsc::native(&crate::silicon::hw::msr())) };
    let store = range(NVRAM.base, NVRAM.end());
    if let Err(what) = fstart_driver_amd::fch::spi::protect::close(&fch, store) {
        fstart_log::error!("flash: {}", what);
    }
}
