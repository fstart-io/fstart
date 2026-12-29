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
use crate::media::{BiosDirectories, Booted};
use fstart_amdfw_format::directory::bios;
use fstart_core::services::{FlashRegion, ServiceError};
use fstart_driver_amd::apob::{Apob, event, restore};
use fstart_driver_amd::ccx::tsc::Tsc;
use fstart_driver_amd::fch::spi::{
    self, Sharing,
    flash::{ERASE_SIZE, Extent, Flash},
};
use fstart_driver_amd::fch::{FchHw, rtc};
use tock_registers::interfaces::ReadWriteable;

/// The APOB NV entry of `media` and bytes of its directory to probe the
/// command engine with, both with their offset in the booted 16 MiB.
fn entry<B: BiosDirectories>(media: &Booted<B>) -> Option<(Extent, u32, &'static [u8])> {
    let (directory, entry) = media.find(bios::APOB_NV)?;
    let range = directory.range(entry).ok()?;
    let extent = Extent {
        offset: range.start as u32,
        size: range.len() as u32,
    };
    let table = directory.extent().ok()?.start;
    Some((extent, table as u32, directory.table()))
}

/// Replace what `extent` holds with `apob`, and read it back.
fn write<F: FchHw>(
    fch: &F,
    clock: Tsc,
    sharing: Sharing,
    apob: &[u8],
    extent: Extent,
    probe: (u32, &[u8]),
) -> Result<(), &'static str> {
    if !spi::decoded(fch) {
        return Err("SPI100 is not decoded at its fixed base");
    }
    if apob.len() > extent.size as usize {
        return Err("the entry is smaller than the APOB");
    }
    // SAFETY: the BSP, from DRAM, before the payload gets the controller;
    // the SoC says whether its SMM handler shares it. The extent is the
    // directory's entry for this copy.
    let mut flash = unsafe { Flash::new(clock, sharing, extent, probe.0, probe.1) }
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
/// `locate` finds where the booted 16 MiB is in the part, before a write.
pub(crate) fn keep<F: FchHw, B: BiosDirectories>(
    name: &str,
    fch: &F,
    clock: Tsc,
    apob: &Apob<'_>,
    media: &Booted<B>,
    locate: impl FnOnce() -> Option<u32>,
) {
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
    keep_context(name, fch, clock, Sharing::Exclusive, apob, media, locate);
}

/// [`keep`] for a SoC whose ABL restores the memory context without
/// saying so in the APOB's 7/3 (Phoenix, where the request is the APCB's).
pub(crate) fn keep_context<F: FchHw, B: BiosDirectories>(
    name: &str,
    fch: &F,
    clock: Tsc,
    sharing: Sharing,
    apob: &Apob<'_>,
    media: &Booted<B>,
    locate: impl FnOnce() -> Option<u32>,
) {
    let context = rtc::extended::<_, rtc::MemoryContext::Register>(fch.io(), rtc::MEMORY_CONTEXT);
    if event::all_events(apob)
        .flatten()
        .any(|(_, event)| event.fails_memory())
    {
        context.modify(rtc::MemoryContext::DISCARD::SET);
        fstart_log::warn!("{}: memory errors: the ABL trains the next boot", name);
        return;
    }
    let Some((mut extent, table, probe)) = entry(media) else {
        fstart_log::warn!("{}: no APOB NV entry: the ABL trains every boot", name);
        return;
    };
    let start = extent.offset as usize;
    let saved = media
        .rom
        .get(start..start + extent.size as usize)
        .and_then(|saved| Apob::new(saved, apob.variant()).ok());
    if saved.is_some_and(|saved| restore::current(apob, &saved)) {
        fstart_log::info!("{}: the flash holds this boot's memory training", name);
    } else {
        let Some(half) = locate() else {
            fstart_log::error!("{}: memory training not saved", name);
            return;
        };
        extent.offset += half;
        fstart_log::info!(
            "{}: saving the memory training: {:#x} bytes at flash {:#x}",
            name,
            apob.bytes().len(),
            extent.offset
        );
        if let Err(why) = write(
            fch,
            clock,
            sharing,
            apob.bytes(),
            extent,
            (half + table, probe),
        ) {
            fstart_log::error!("{}: memory training not saved: {}", name, why);
            return;
        }
        fstart_log::info!("{}: memory training saved", name);
    }
    context.modify(rtc::MemoryContext::BIT0::CLEAR + rtc::MemoryContext::SIGNED_OFF::SET);
}
