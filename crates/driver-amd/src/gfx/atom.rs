// SPDX-License-Identifier: MIT OR Apache-2.0
//! An AMD ATOM video BIOS image, as Linux amdgpu takes it from the VFCT
//! (`amdgpu_bios.c`: `check_atom_bios`, then `amdgpu_atombios_init`), and
//! the board's displays written into it.
//!
//! A generic APU image (`113-PHXGENERIC-001`) lists placeholder connectors
//! (object IDs `0x3n15`) the firmware replaces before the OS sees it; DC
//! has no connector of type 0x15 and would create no display. The vendor
//! firmware does it in two steps, both reproduced here: the SoC code fills
//! the integrated system information's external display paths from the
//! board's DDIs (openSIL `PopulateSystemInfoTablePhx`), then the AMD GOP
//! rewrites each placeholder from its path (GOP 3.8.8 RVA 0xb384). Layouts:
//! AMD's public `atomfirmware.h`.
use zerocopy::{
    FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned,
    little_endian::{U16, U32},
};

/// Why an image is not, or cannot become, the video BIOS of a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// No 0x55AA option ROM header, or shorter than its header.
    NotRom,
    /// The ROM header at +0x48 is not `ATOM`.
    NotAtom,
    /// The PCI data structure names another device.
    Device { vendor: u16, device: u16 },
    /// A data table is missing, of an unknown revision or out of bounds.
    Table(&'static str),
}

fn le16(rom: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(rom.get(at..at + 2)?.try_into().ok()?))
}

/// The ROM header (`atom_rom_header_v2_2`).
fn rom_header(rom: &[u8]) -> Result<usize, Error> {
    if rom.get(..2) != Some(&[0x55, 0xaa]) || rom.len() < 0x4a {
        return Err(Error::NotRom);
    }
    let header = usize::from(le16(rom, 0x48).ok_or(Error::NotRom)?);
    if header == 0 || rom.get(header + 4..header + 8) != Some(b"ATOM") {
        return Err(Error::NotAtom);
    }
    Ok(header)
}

/// Check that `rom` is an ATOM video BIOS for PCI `vendor:device`: the
/// option ROM signature, `ATOM` where the ROM header (+0x48) points (what
/// amdgpu checks) and the IDs of its PCI data structure (what the VFCT
/// entry claims for it).
pub fn check(rom: &[u8], vendor: u16, device: u16) -> Result<(), Error> {
    rom_header(rom)?;
    let pcir = usize::from(le16(rom, 0x18).ok_or(Error::NotRom)?);
    let ids = (le16(rom, pcir + 4), le16(rom, pcir + 6));
    match (rom.get(pcir..pcir + 4), ids) {
        (Some(b"PCIR"), (Some(v), Some(d))) if (v, d) == (vendor, device) => Ok(()),
        (Some(b"PCIR"), (Some(vendor), Some(device))) => Err(Error::Device { vendor, device }),
        _ => Err(Error::NotRom),
    }
}

/// Index of a data table in `atom_master_list_of_data_tables_v2_1`.
const DISPLAY_OBJECTS: usize = 22;
const INTEGRATED_SYSTEM_INFO: usize = 30;

/// Data table `index` as `(offset, size)` if it is of revision
/// `format.content`.
fn data_table(rom: &[u8], index: usize, revision: (u8, u8)) -> Result<(usize, usize), Error> {
    let master = le16(rom, rom_header(rom)? + 0x20).ok_or(Error::NotAtom)?;
    let at = usize::from(le16(rom, usize::from(master) + 4 + 2 * index).unwrap_or(0));
    let size = usize::from(le16(rom, at).unwrap_or(0));
    match rom.get(at + 2..at + 4) {
        Some(&[format, content]) if at != 0 && (format, content) == revision => {
            rom.get(at..at + size)
                .ok_or(Error::Table("data table bounds"))?;
            Ok((at, size))
        }
        _ => Err(Error::Table("data table revision")),
    }
}

/// One external display path (`atom_ext_display_path`, openSIL
/// `EXT_DISPLAY_PATH`): what a DDI drives.
#[repr(C)]
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    FromBytes,
    IntoBytes,
    Immutable,
    KnownLayout,
    Unaligned,
)]
pub struct ExtPath {
    /// `ATOM_DEVICE_*_SUPPORT`; 0 disables the path.
    pub device_tag: U16,
    pub acpi_enum: U16,
    /// The connector object ID, enum in bits 8-10.
    pub connector: U16,
    pub aux: u8,
    pub hpd: u8,
    pub ext_encoder: U16,
    pub channel_mapping: u8,
    pub pn_invert: u8,
    /// `EXT_DISPLAY_PATH_CAPS__*`.
    pub caps: U32,
}
const _: () = assert!(size_of::<ExtPath>() == 16);

/// The external display paths of `atom_external_display_connection_info`.
pub const EXT_PATHS: usize = 7;

/// What the integrated system information says of the DRAM
/// (`ApplyIntegratedSysInfoOverridePhx`): DC's bandwidth model takes the
/// channel width from the type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Memory {
    /// `atom_dmi_t17_mem_type_def`: 0x22 DDR5, 0x23 LPDDR5.
    pub kind: u8,
    pub channels: u8,
}

/// Write the board's displays and DRAM into `rom`: the integrated system
/// information (v2.2) gets `paths` and `memory`, then each placeholder
/// connector of the display object table (v1.4) becomes the connector of
/// its path, as the GOP does.
pub fn patch(rom: &mut [u8], paths: &[ExtPath; EXT_PATHS], memory: Memory) -> Result<(), Error> {
    let (info, size) = data_table(rom, INTEGRATED_SYSTEM_INFO, (2, 2))?;
    // extdispconninfo at +0x80: its header, a GUID, then the paths.
    let first = info + 0x94;
    if size < 0x94 + size_of_val(paths) {
        return Err(Error::Table("integrated system information size"));
    }
    rom[first..first + size_of_val(paths)].copy_from_slice(paths.as_bytes());
    rom[info + 0x1a] = memory.kind;
    rom[info + 0x1b] = memory.channels;
    connectors(rom, paths)?;
    // The image sums to zero through the byte at 0x21, as AMD's images
    // and the vendor's patched one do.
    let image = (usize::from(rom[2]) * 512).min(rom.len());
    rom[0x21] = 0;
    rom[0x21] = rom[..image]
        .iter()
        .fold(0u8, |sum, &b| sum.wrapping_sub(b));
    Ok(())
}

/// Read a record list of the display object table at `table`: the record
/// of `kind` at `offset` (relative to the table), if any.
fn record(rom: &[u8], table: usize, offset: u16, kind: u8) -> Option<usize> {
    if offset == 0 {
        return None;
    }
    let mut at = table + usize::from(offset);
    loop {
        let (&found, &size) = (rom.get(at)?, rom.get(at + 1)?);
        match found {
            0xff => return None,
            _ if found == kind => return Some(at),
            _ if size == 0 => return None,
            _ => at += usize::from(size),
        }
    }
}

/// The GOP's placeholder rewrite (RVA 0xb384, 0xb52c). Every connector
/// object `0x3n15` takes path n-1: its device tag, connector ID, AUX
/// (0x90 + index) and HPD (1 + index) records and encoder capabilities;
/// a path with tag 0 or 0xffff removes it. The supported devices are the
/// connectors' tags.
fn connectors(rom: &mut [u8], paths: &[ExtPath; EXT_PATHS]) -> Result<(), Error> {
    let (table, size) = data_table(rom, DISPLAY_OBJECTS, (1, 4))?;
    let count = usize::from(rom[table + 6]);
    if size < 8 + 16 * count {
        return Err(Error::Table("display object table size"));
    }
    let mut supported = 0;
    for object in (0..count).map(|i| table + 8 + 16 * i) {
        let field = |rom: &[u8], at| le16(rom, object + at).unwrap_or(0);
        let id = field(rom, 0);
        if id & 0x7000 != 0x3000 {
            continue;
        }
        if id & 0xff != 0x15 {
            supported |= field(rom, 0xc);
            continue;
        }
        let index = usize::from((id >> 8) & 7).wrapping_sub(1);
        let path = paths
            .get(index)
            .ok_or(Error::Table("placeholder connector"))?;
        let tag = path.device_tag.get();
        let (id, tag) = match tag {
            0 | 0xffff => (0, 0),
            _ => (path.connector.get(), tag),
        };
        rom[object + 0xc..object + 0xe].copy_from_slice(&tag.to_le_bytes());
        rom[object..object + 2].copy_from_slice(&id.to_le_bytes());
        if tag == 0 {
            continue;
        }
        supported |= tag;
        let records = field(rom, 2);
        // The LUT the misc object 0x7103 carries is 0x90 + index for AUX
        // and 1 + index for HPD, which the GOP falls back to as well.
        let lut = |index: u8, base: u8| if index == 0xff { 0 } else { index + base };
        if let Some(aux) = record(rom, table, records, 1) {
            rom[aux + 2] = lut(path.aux, 0x90);
            if let Some(hpd) = record(rom, table, records, 2) {
                rom[hpd + 2] = lut(path.hpd, 1);
            }
        }
        if let Some(caps) = record(rom, table, field(rom, 8), 0x14) {
            let caps = caps + 2..caps + 6;
            let encoder = u32::from_le_bytes(rom[caps.clone()].try_into().unwrap_or_default());
            rom[caps].copy_from_slice(&encoder_caps(encoder, path.caps.get()).to_le_bytes());
        }
    }
    rom[table + 4..table + 6].copy_from_slice(&supported.to_le_bytes());
    Ok(())
}

/// A path's capabilities as an encoder capability record
/// (`ATOM_ENCODER_CAP_RECORD_*`): (path bit, record bit, inverted).
const ENCODER_CAPS: [(u32, u32, bool); 13] = [
    (0, 1, true),   // HBR2 disable → HBR2 enable
    (7, 3, true),   // HBR3 disable → HBR3 enable
    (8, 8, false),  // USB-C
    (9, 2, true),   // HDMI 2.0 disable → HDMI 6 Gbps enable
    (20, 4, false), // DP2
    (21, 5, false), // UHBR10
    (22, 6, false), // UHBR13.5
    (23, 7, false), // UHBR20
    (25, 9, false), // HDMI FRL
    (26, 10, false),
    (27, 11, false),
    (28, 12, false),
    (29, 13, false), // USB4 DPIA
];

fn encoder_caps(record: u32, path: u32) -> u32 {
    ENCODER_CAPS
        .iter()
        .fold(record, |record, &(from, to, inverted)| {
            if (path >> from & 1 != 0) != inverted {
                record | 1 << to
            } else {
                record & !(1 << to)
            }
        })
}
