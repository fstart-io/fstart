// SPDX-License-Identifier: MIT OR Apache-2.0
//! An AMD ATOM video BIOS image, as Linux amdgpu takes it from the VFCT
//! (`amdgpu_bios.c`: `check_atom_bios`, then `amdgpu_atombios_init`).
//! Layouts: AMD's public `atomfirmware.h`.

/// Why an image is not the video BIOS of a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// No 0x55AA option ROM header, or shorter than its header.
    NotRom,
    /// The ROM header at +0x48 is not `ATOM`.
    NotAtom,
    /// The PCI data structure names another device.
    Device { vendor: u16, device: u16 },
}

fn le16(rom: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(rom.get(at..at + 2)?.try_into().ok()?))
}

/// Check that `rom` is an ATOM video BIOS for PCI `vendor:device`: the
/// option ROM signature, `ATOM` where the ROM header (+0x48) points (what
/// amdgpu checks) and the IDs of its PCI data structure (what the VFCT
/// entry claims for it).
pub fn check(rom: &[u8], vendor: u16, device: u16) -> Result<(), Error> {
    if rom.get(..2) != Some(&[0x55, 0xaa]) || rom.len() < 0x4a {
        return Err(Error::NotRom);
    }
    let header = usize::from(le16(rom, 0x48).ok_or(Error::NotRom)?);
    if header == 0 || rom.get(header + 4..header + 8) != Some(b"ATOM") {
        return Err(Error::NotAtom);
    }
    let pcir = usize::from(le16(rom, 0x18).ok_or(Error::NotRom)?);
    let ids = (le16(rom, pcir + 4), le16(rom, pcir + 6));
    match (rom.get(pcir..pcir + 4), ids) {
        (Some(b"PCIR"), (Some(v), Some(d))) if (v, d) == (vendor, device) => Ok(()),
        (Some(b"PCIR"), (Some(vendor), Some(device))) => Err(Error::Device { vendor, device }),
        _ => Err(Error::NotRom),
    }
}
