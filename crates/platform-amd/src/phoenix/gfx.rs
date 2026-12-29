// SPDX-License-Identifier: MIT OR Apache-2.0
use super::Phoenix;
use crate::soc::Ctx;
use fstart_driver_amd::gfx;
use fstart_pci::PciAddress;

pub(super) fn bridge() -> PciAddress {
    PciAddress::new(0, 0, 8, 1)
}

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
