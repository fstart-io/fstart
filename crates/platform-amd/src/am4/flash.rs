// SPDX-License-Identifier: MIT OR Apache-2.0
//! The boot flash the vendor's PSP firmware is in: what the PSP keeps
//! there.
#[cfg(all(feature = "bundle", target_os = "none"))]
use super::layout::LAYOUT;
use crate::smm::PspNv;
use fstart_driver_amd::{ccx::tsc::Tsc, fch::FchHw};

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
