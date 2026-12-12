// SPDX-License-Identifier: MIT OR Apache-2.0
//! The GPU (DCN 3.1.4, 1002:15bf on Phoenix) as Linux amdgpu needs it:
//! the DRAM map in its registers, the legacy VGA ranges and a VFCT with its
//! video BIOS, which describes the board's displays. No pre-OS display:
//! amdgpu runs the BIOS's ASIC_Init, loads DMCUB and trains every link
//! itself.
use super::Phoenix;
use crate::soc::Ctx;
use fstart_driver_amd::{apob::sysmap::Hole, gfx};
use fstart_pci::PciAddress;

/// The internal GPP bridge to bus A, 0:8.1, with the GPU as function 0
/// behind it (openSIL `GfxProgramVgaEn`).
pub(super) fn bridge() -> PciAddress {
    PciAddress::new(0, 0, 8, 1)
}

/// openSIL `GfxInitPhx` at its place in timepoint 1 (after the NBIO's
/// top of memory, before MPIO): the GPU's copy of the DRAM map. Returns
/// the UMA, which stays reserved through the OS handoff; `None` without
/// one (the PSP carved no frame buffer), where openSIL leaves the GPU's
/// DRAM map alone too.
pub fn initialize(ctx: &Ctx<'_, Phoenix>) -> Result<Option<Hole>, &'static str> {
    let memory = ctx.memory;
    let Some(uma) = gfx::phx::uma(memory.apob.ok_or("GFX APOB")?)? else {
        fstart_log::warn!("phoenix: no UMA, the GPU's DRAM map left alone");
        return Ok(None);
    };
    fstart_log::info!(
        "phoenix: UMA {} + {}",
        fstart_log::Hex(uma.base),
        fstart_log::Hex(uma.size)
    );
    gfx::phx::initialize(&ctx.hw.dies[0].smn(), memory.top_mem, memory.top_mem2);
    Ok(Some(uma))
}

/// The VFCT for the GPU at `address`, with the FFS's video BIOS
/// `pci1002,<device>.rom`: amdgpu's only source for it on an APU the
/// firmware did not post (`amdgpu_get_bios_apu` tries the VFCT first, then
/// the frame buffer BAR, which holds no image here). The image gets the
/// board's displays and the DRAM ([`gfx::atom::patch`]), so a generic one
/// as AMD ships it works. `Ok(None)`: the FFS has no video BIOS for this
/// GPU, and amdgpu will not probe.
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
    gfx::atom::check(rom, vendor, device).map_err(|_| "VGA ROM")?;
    let memory = gfx::phx::memory(&ctx.hw.dies[0].smn())?;
    let mut rom = rom.to_vec();
    let paths = gfx::phx::display_paths(&ctx.config.ddis);
    gfx::atom::patch(&mut rom, &paths, memory).map_err(|_| "VGA ROM tables")?;
    fstart_log::info!("phoenix: VFCT with {}", name.as_str());
    fstart_acpi::vfct::build_vfct(
        [0; 16],
        &[fstart_acpi::vfct::VbiosImage {
            segment: address.segment(),
            bus: address.bus(),
            device: address.device(),
            function: address.function(),
            vendor_id: vendor,
            device_id: device,
            subsystem_vendor_id: gpu.read16(0x2c),
            subsystem_id: gpu.read16(0x2e),
            // As coreboot: no image revision, not the PCI revision ID.
            revision: 0,
            rom: &rom,
        }],
    )
    .map(Some)
    .map_err(|_| "VGA VFCT")
}
