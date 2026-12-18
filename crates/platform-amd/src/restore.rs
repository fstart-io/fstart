// SPDX-License-Identifier: MIT OR Apache-2.0
//! Memory context restore: the boot keeps the ABL's DRAM training in the
//! flash, and the ABL of the next boot restores it instead of training
//! ([`fstart_driver_amd::apob::restore`]).
//!
//! The flash copy is the BIOS directory's APOB NV entry (0x63), written
//! through the FCH's SPI100 command engine only when this boot's training
//! is not what it holds. The CMOS sign-off tells the ABL that the boot on
//! that training reached the payload: the ABL clears it on every boot and
//! trains when the last boot left none, whatever the flash holds (S8040,
//! S4056). So a boot that stops before the payload costs the next one a
//! training, and nothing is restored that never booted. Writing the copy
//! takes 3 to 4 s (S8040: 0x436d0 bytes, S4056: 0x57908), on the boots
//! that trained.
use crate::media::Booted;
use fstart_amdfw_format::{Flash as Image, ROM2_BASE, directory::bios};
use fstart_core::services::{FlashRegion, ServiceError};
use fstart_driver_amd::apob::{Apob, event, restore};
use fstart_driver_amd::ccx::tsc::Tsc;
use fstart_driver_amd::fch::spi::flash::{ERASE_SIZE, Extent, Flash};
use fstart_driver_amd::fch::{FchHw, SPI_BASE, lpc, rtc};
use fstart_driver_amd::window::Window;
use tock_registers::interfaces::{ReadWriteable, Readable};

/// The APOB NV entry of `media` and bytes of its directory to probe the
/// command engine with, both with their offset in the part.
fn entry(media: &Booted) -> Option<(Extent, u32, &'static [u8])> {
    let (directory, entry) = Image::region(media.rom, 0, ROM2_BASE, media.profile)
        .bios_directories_checked(media.profile.bios)
        .ok()?
        .find(bios::APOB_NV, None, None)?;
    let range = directory.range(entry).ok()?;
    let extent = Extent {
        offset: media.offset + range.start as u32,
        size: range.len() as u32,
    };
    let table = directory.extent().ok()?.start;
    Some((extent, media.offset + table as u32, directory.table()))
}

/// Replace what `extent` holds with `apob`, and read it back.
fn write<F: FchHw>(
    fch: &F,
    clock: Tsc,
    apob: &[u8],
    extent: Extent,
    probe: (u32, &[u8]),
) -> Result<(), &'static str> {
    if fch.lpc().at(lpc::SPI_BASE_ADDRESS).read(lpc::SpiBase::BASE) != SPI_BASE >> 8 {
        return Err("SPI100 is not decoded at its fixed base");
    }
    if apob.len() > extent.size as usize {
        return Err("the entry is smaller than the APOB");
    }
    // SAFETY: the BSP, from DRAM, before the payload gets the controller;
    // `Flash` claims `SPI_MISC_CNTRL.HBIOS_OWNS` around each SPI transaction
    // so SMM P2C returns `SPI_BUSY` instead of colliding. The extent is the
    // directory's entry for this copy.
    let mut flash = unsafe { Flash::new(clock, extent, probe.0, probe.1) }
        .ok()
        .filter(Flash::writable)
        .ok_or("the SPI100 command engine does not reach the entry")?;
    let mut copy = || -> Result<bool, ServiceError> {
        flash.erase(0, (apob.len() as u32).next_multiple_of(ERASE_SIZE))?;
        flash.program(0, apob)?;
        let mut read = [0u8; 256];
        for (offset, written) in (0..).step_by(read.len()).zip(apob.chunks(read.len())) {
            let read = &mut read[..written.len()];
            flash.read(offset, read)?;
            if read != written {
                return Ok(false);
            }
        }
        Ok(true)
    };
    match copy() {
        Ok(true) => Ok(()),
        Ok(false) => Err("the flash does not read back what was written"),
        Err(_) => Err("the flash command failed"),
    }
}

/// Keep the training of `apob`, this boot's, for the ABL of the next: in
/// the flash unless it is there, then signed off. A boot whose memory
/// failed has the ABL train again, as does anything that goes wrong here:
/// the sign-off is only for a copy that is in the flash.
pub(crate) fn keep<F: FchHw>(name: &str, fch: &F, clock: Tsc, apob: &Apob<'_>, media: &Booted) {
    match restore::requested(apob) {
        Ok(true) => {}
        Ok(false) => {
            fstart_log::info!("{}: the ABL does not restore the memory context", name);
            return;
        }
        Err(_) => {
            fstart_log::warn!("{}: APOB without the ABL's configuration (7/3)", name);
            return;
        }
    }
    keep_context(name, fch, clock, apob, media);
}

/// [`keep`] without the `7/3 +0x64` request check, for dies whose ABL leaves
/// that byte zero even when memory context restore is active (Phoenix:
/// `AmdPspDxeV2Phx` queries APCB directly rather than `7/3 +0x64`).
pub(crate) fn keep_context<F: FchHw>(
    name: &str,
    fch: &F,
    clock: Tsc,
    apob: &Apob<'_>,
    media: &Booted,
) {
    let context = rtc::extended::<_, rtc::MemoryContext::Register>(fch.io(), rtc::MEMORY_CONTEXT);
    if event::all_events(apob).any(|entry| entry.map_or(true, |(_, event)| event.fails_memory())) {
        context.modify(rtc::MemoryContext::DISCARD::SET);
        fstart_log::warn!("{}: memory errors: the ABL trains the next boot", name);
        return;
    }
    let Some((extent, table, probe)) = entry(media) else {
        fstart_log::warn!("{}: no APOB NV entry: the ABL trains every boot", name);
        return;
    };
    let start = (extent.offset - media.offset) as usize;
    let saved = media
        .rom
        .get(start..start + extent.size as usize)
        .and_then(|saved| Apob::new(saved, apob.variant()).ok());
    match saved.map(|saved| restore::first_mismatch(apob, &saved)) {
        Some(None) => {
            // Matching selected entries does not tell us whether the ABL
            // restored the cache, or whether the entire APOB is identical.
            fstart_log::info!("{}: saved APOB training HMACs match", name);
        }
        mismatch => {
            if let Some(Some((group, kind))) = mismatch {
                fstart_log::info!(
                    "{}: flash memory training differs at {:#x}/{:#x}",
                    name,
                    group,
                    kind
                );
            }
            fstart_log::info!(
                "{}: saving the memory training: {:#x} bytes at flash {:#x}",
                name,
                apob.bytes().len(),
                extent.offset
            );
            if let Err(why) = write(fch, clock, apob.bytes(), extent, (table, probe)) {
                fstart_log::error!("{}: memory training not saved: {}", name, why);
                return;
            }
            fstart_log::info!("{}: memory training saved", name);
        }
    }
    context.modify(rtc::MemoryContext::BIT0::CLEAR + rtc::MemoryContext::SIGNED_OFF::SET);
}
