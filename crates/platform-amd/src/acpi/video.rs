// SPDX-License-Identifier: MIT OR Apache-2.0
//! A display function's video BIOS for the OS: its `_ROM` below a root
//! bridge of the DSDT, and the VFCT of an APU's GPU.

extern crate alloc;

use alloc::{format, vec::Vec};

use fstart_acpi::AmlError;
use fstart_acpi::aml_linker::{device_vec, scope_vec};
use fstart_acpi_macros::acpi_dsl;

use super::dsdt::bridge_name;

/// Attach a ROM to the actual display function under the root bridge
/// `PCI{root}`. The bridges of a root bus already have their `RPdf` nodes
/// (and `_PRT`); do not duplicate them. Further bridge/function nodes use
/// their real slot/function `_ADR`, never a hard-coded GPU bus number. The
/// ROM method itself is platform-independent.
pub fn video_rom_aml(
    root: u8,
    path: &[fstart_pci::PciAddress],
    rom: &[u8],
) -> Result<Vec<u8>, AmlError> {
    if path.is_empty() {
        return Err(AmlError::InvalidPath);
    }
    let mut body = fstart_acpi::video::rom_aml(rom)?;
    for (index, address) in path.iter().enumerate().rev() {
        if index == 0 && path.len() > 1 {
            let bridge = bridge_name(address.device(), address.function());
            let bridge = core::str::from_utf8(&bridge).map_err(|_| AmlError::InvalidPath)?;
            return scope_vec(&format!(r"\_SB.PCI{root}.{bridge}"), &body);
        }
        let devfn = fstart_pci::devfn(address.device(), address.function());
        let adr = u32::from(address.device()) << 16 | u32::from(address.function());
        let mut content = Vec::new();
        acpi_dsl! { Name("_ADR", #{dword adr}); }.emit(&mut content)?;
        content.extend(body);
        body = device_vec(&format!("D{devfn:03X}"), &content)?;
    }
    scope_vec(&format!(r"\_SB.PCI{root}"), &body)
}

/// The VFCT for the display function `gpu` with the video BIOS image
/// `rom`: where the OS's driver for an APU's GPU takes the image from. The
/// entry names the function itself, with its own IDs also where the
/// image's PCI data structure names a compatible device, and gives no
/// image revision (the function's PCI revision ID is not one).
pub fn vfct(gpu: &fstart_pci::EcamDevice, rom: &[u8]) -> Result<Vec<u8>, AmlError> {
    /// The subsystem vendor ID and the subsystem ID of a type 0 header.
    const SUBSYSTEM_VENDOR_ID: u16 = 0x2c;
    const SUBSYSTEM_ID: u16 = 0x2e;
    let address = gpu.address();
    fstart_acpi::vfct::build_vfct(
        [0; 16],
        &[fstart_acpi::vfct::VbiosImage {
            segment: address.segment(),
            bus: address.bus(),
            device: address.device(),
            function: address.function(),
            vendor_id: gpu.vendor_id(),
            device_id: gpu.device_id(),
            subsystem_vendor_id: gpu.read16(SUBSYSTEM_VENDOR_ID),
            subsystem_id: gpu.read16(SUBSYSTEM_ID),
            revision: 0,
            rom,
        }],
    )
}
