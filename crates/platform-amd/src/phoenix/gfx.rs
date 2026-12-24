// SPDX-License-Identifier: MIT OR Apache-2.0
//! The GPU (DCN 3.1.4, 1002:15bf on Phoenix) as the OS's driver needs it:
//! the DRAM map in its registers, the legacy VGA ranges and a VFCT with its
//! video BIOS, which describes the board's displays. No pre-OS display:
//! the driver runs the video BIOS's initialization, loads the display
//! firmware and trains every link itself.
use super::Phoenix;
use crate::soc::Ctx;
use fstart_driver_amd::gfx;
use fstart_pci::PciAddress;

/// The internal GPP bridge to bus A, 0:8.1, with the GPU as function 0
/// behind it.
pub(super) fn bridge() -> PciAddress {
    PciAddress::new(0, 0, 8, 1)
}

/// After the NBIO's top of memory, before MPIO: the GPU's copy of the
/// DRAM map. Without a UMA (the PSP carved no frame buffer) the GPU's DRAM
/// map is left alone.
#[inline]
pub fn initialize(ctx: &Ctx<'_, Phoenix>) -> Result<(), &'static str> {
    let memory = ctx.memory;
    let Some(uma) = gfx::phx::uma(memory.apob.ok_or("GFX APOB")?)? else {
        fstart_log::warn!("phoenix: no UMA, the GPU's DRAM map left alone");
        return Ok(());
    };
    fstart_log::info!(
        "phoenix: UMA {} + {}",
        fstart_log::Hex(uma.base),
        fstart_log::Hex(uma.size)
    );
    gfx::phx::initialize(&ctx.hw.dies[0].smn(), memory.top_mem, memory.top_mem2);
    Ok(())
}

/// The VFCT for the GPU at `address`, with the FFS's video BIOS
/// `pci1002,<device>.rom`: the OS driver's only source for it on an APU
/// the firmware did not post (the frame buffer BAR holds no image here).
/// The image gets the board's displays and the DRAM
/// ([`gfx::atom::VideoBios::with_displays`]), so a generic one as AMD ships
/// it works.
/// `Ok(None)`: the FFS has no video BIOS for this GPU, and the OS's driver
/// will not probe.
#[inline]
pub(super) fn vfct(
    ctx: &Ctx<'_, Phoenix>,
    pci: &fstart_pci::PciEcam,
    address: PciAddress,
) -> Result<Option<alloc::vec::Vec<u8>>, &'static str> {
    let gpu = pci.device(address).ok_or("VGA device")?;
    let (vendor, device) = (gpu.read16(0), gpu.read16(2));
    let name = alloc::format!("pci{vendor:04x},{device:04x}.rom");
    let Some(rom) = fstart_core::services::ffs_context::read_verified_asset(&name) else {
        fstart_log::error!("phoenix: no {} in the FFS: no VFCT", name.as_str());
        return Ok(None);
    };
    let bios = gfx::atom::VideoBios::parse(rom, vendor, gfx::phx::video_bios_device(device))
        .map_err(|_| "VGA ROM")?;
    let memory = gfx::phx::memory(&ctx.hw.dies[0].smn())?;
    let paths = gfx::phx::display_paths(&ctx.config.ddis);
    let rom = bios
        .with_displays(&paths, memory)
        .map_err(|_| "VGA ROM tables")?;
    fstart_log::info!("phoenix: VFCT with {}", name.as_str());
    crate::acpi::vfct(&gpu, &rom)
        .map(Some)
        .map_err(|_| "VGA VFCT")
}
