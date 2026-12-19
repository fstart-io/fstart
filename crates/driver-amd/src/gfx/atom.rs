// SPDX-License-Identifier: MIT OR Apache-2.0
//! An AMD ATOM video BIOS image, as the OS's GPU driver takes it from the
//! VFCT, and the board's displays written into it.
//!
//! A generic APU image (`113-PHXGENERIC-001`) lists placeholder connectors
//! (object IDs `0x3n15`) the firmware replaces before the OS sees it: no
//! display has a connector of type 0x15, and the driver would create
//! none. The vendor firmware does it in two steps, both done here: its SoC
//! code fills the integrated system information's external display paths
//! from the board's DDIs, then its GOP driver rewrites each placeholder
//! from its path. The layouts are those of AMD's ATOM firmware interface.
//!
//! Every structure is read as its layout inside the bytes that are its
//! own: the image inside the ROM, a data table inside the image, an object
//! and a record inside the display object table.
extern crate alloc;

use alloc::vec::Vec;
use core::ops::Range;
use fstart_pci::rom::X86Image;
use tock_registers::{LocalRegisterCopy, fields::Field, register_bitfields};
use zerocopy::{
    FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned,
    little_endian::{U16, U32},
};

register_bitfields![u16,
    /// The ID of a display object, 16 bits.
    pub ObjectId [
        ID OFFSET(0) NUMBITS(8) [
            Hdmi = 0x0c,
            DisplayPort = 0x13,
            Edp = 0x14,
            /// What a generic image lists where a board's connector goes.
            Placeholder = 0x15
        ],
        /// Which one of its kind, from 1.
        ENUM OFFSET(8) NUMBITS(3) [],
        KIND OFFSET(12) NUMBITS(3) [
            Connector = 3
        ]
    ]
];

register_bitfields![u32,
    /// The capabilities of an external display path, 32 bits.
    pub PathCaps [
        HBR2_DISABLE OFFSET(0) NUMBITS(1) [],
        /// Fixed voltage swing.
        FIXED_VS OFFSET(1) NUMBITS(1) [],
        HBR3_DISABLE OFFSET(7) NUMBITS(1) [],
        USB_C OFFSET(8) NUMBITS(1) [],
        HDMI20_DISABLE OFFSET(9) NUMBITS(1) [],
        DP2 OFFSET(20) NUMBITS(1) [],
        UHBR10 OFFSET(21) NUMBITS(1) [],
        UHBR13_5 OFFSET(22) NUMBITS(1) [],
        UHBR20 OFFSET(23) NUMBITS(1) [],
        /// The HDMI FRL rates.
        HDMI_FRL OFFSET(25) NUMBITS(4) [],
        /// A DisplayPort tunnel of a USB4 router.
        DPIA OFFSET(29) NUMBITS(1) []
    ],
    /// An encoder capability record's word, 32 bits.
    EncoderCaps [
        HBR2 OFFSET(1) NUMBITS(1) [],
        HDMI_6GBPS OFFSET(2) NUMBITS(1) [],
        HBR3 OFFSET(3) NUMBITS(1) [],
        DP2 OFFSET(4) NUMBITS(1) [],
        UHBR10 OFFSET(5) NUMBITS(1) [],
        UHBR13_5 OFFSET(6) NUMBITS(1) [],
        UHBR20 OFFSET(7) NUMBITS(1) [],
        USB_C OFFSET(8) NUMBITS(1) [],
        HDMI_FRL OFFSET(9) NUMBITS(4) [],
        DPIA OFFSET(13) NUMBITS(1) []
    ]
];

/// Why an image is not, or cannot become, the video BIOS of a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Not a legacy x86 option ROM image ([`X86Image`]).
    NotRom,
    /// The ROM header at +0x48 is not `ATOM`.
    NotAtom,
    /// The image's PCI data structure names another device.
    Device,
    /// A data table is missing, of an unknown revision or out of bounds.
    Table(&'static str),
    /// A display path names an AUX channel or an HPD input the table's
    /// IDs cannot count.
    Path,
}

/// `T` at `offset` of `bytes`, if all of it lies inside.
fn at<T: FromBytes + KnownLayout + Immutable>(bytes: &[u8], offset: usize) -> Option<&T> {
    Some(T::ref_from_prefix(bytes.get(offset..)?).ok()?.0)
}

/// The header every ATOM table starts with (`atom_common_table_header`),
/// 4 bytes.
#[repr(C)]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned,
)]
pub struct Header {
    /// 0x00: the table's size, this header included.
    pub size: U16,
    /// 0x02: the table's revision is `format.content`.
    pub format: u8,
    /// 0x03
    pub content: u8,
}

impl Header {
    /// The table that starts with a header at `offset` of `image`: its
    /// revision and where its bytes are. `None` for offset 0 (no table),
    /// for a table that does not lie inside `image` and for a size that
    /// leaves out the header.
    fn table(image: &[u8], offset: u16) -> Option<((u8, u8), Range<usize>)> {
        let start = usize::from(offset);
        let header = at::<Self>(image, start)?;
        let size = usize::from(header.size.get());
        let table = start..start.checked_add(size)?;
        (start != 0 && size >= size_of::<Self>() && table.end <= image.len())
            .then_some(((header.format, header.content), table))
    }
}

/// Where an image keeps the offset of its [`RomHeader`].
const ROM_HEADER_POINTER: usize = 0x48;
/// The byte that makes an image sum to zero, in AMD's images and in the
/// vendor firmware's patched one.
const CHECKSUM: usize = 0x21;

/// The ATOM ROM header (`atom_rom_header_v2_2`) up to its master data
/// table offset, 0x22 bytes.
#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct RomHeader {
    /// 0x00
    _header: Header,
    /// 0x04: [`Self::SIGNATURE`].
    signature: [u8; 4],
    /// 0x08: the image's segment, the offsets of its code, strings and
    /// command tables, and the subsystem IDs.
    _code: [u8; 0x18],
    /// 0x20: where in the image the master data table is.
    master_data_table: U16,
}

impl RomHeader {
    const SIGNATURE: [u8; 4] = *b"ATOM";
}

/// A data table by its index in the master data table's list
/// (`atom_master_list_of_data_tables_v2_1`).
#[derive(Debug, Clone, Copy)]
enum DataTable {
    DisplayObjects = 22,
    IntegratedSystemInfo = 30,
}

/// An ATOM video BIOS for one device: an option ROM image whose PCI data
/// structure names the device (what the VFCT entry claims for it), with
/// `ATOM` where its ROM header points (what the OS's driver looks for).
#[derive(Clone, Copy)]
pub struct VideoBios<'a> {
    /// What the image was found at the start of.
    rom: &'a [u8],
    /// The image: as large as its option ROM header says.
    image: &'a [u8],
    header: &'a RomHeader,
}

impl<'a> VideoBios<'a> {
    /// The video BIOS for PCI `vendor:device` that `rom` starts with.
    pub fn parse(rom: &'a [u8], vendor: u16, device: u16) -> Result<Self, Error> {
        let image = X86Image::parse(rom).ok_or(Error::NotRom)?;
        if !image.is_for(vendor, device) {
            return Err(Error::Device);
        }
        let image = image.bytes();
        let header = at::<U16>(image, ROM_HEADER_POINTER)
            .map(|offset| usize::from(offset.get()))
            .filter(|&offset| offset != 0)
            .and_then(|offset| at::<RomHeader>(image, offset))
            .filter(|header| header.signature == RomHeader::SIGNATURE)
            .ok_or(Error::NotAtom)?;
        Ok(Self { rom, image, header })
    }

    /// Where data table `which` is in the image, if it is of `revision`
    /// (`format.content`).
    fn table(&self, which: DataTable, revision: (u8, u8)) -> Result<Range<usize>, Error> {
        let (_, master) = Header::table(self.image, self.header.master_data_table.get())
            .ok_or(Error::Table("master data table"))?;
        // The list of offsets is the table behind its header: as many
        // tables as the master data table's size holds.
        let list = &self.image[master][size_of::<Header>()..];
        let (list, _) = <[U16]>::ref_from_prefix_with_elems(list, list.len() / size_of::<U16>())
            .map_err(|_| Error::Table("master data table"))?;
        let offset = list.get(which as usize).map_or(0, |offset| offset.get());
        match Header::table(self.image, offset) {
            Some((found, table)) if found == revision => Ok(table),
            Some(_) => Err(Error::Table("data table revision")),
            None => Err(Error::Table("data table bounds")),
        }
    }

    /// The image with the board's displays and DRAM in it: the integrated
    /// system information (v2.2) gets `paths` and `memory`, then each
    /// placeholder connector of the display object table (v1.4) becomes
    /// the connector of its path, as the GOP does. What follows the image
    /// in the ROM stays behind it.
    ///
    /// Both tables are found and bounded before a byte changes, and only
    /// the copy changes: an image whose tables cannot take the displays
    /// gives an error and no image.
    pub fn with_displays(
        &self,
        paths: &[ExtPath; EXT_PATHS],
        memory: Memory,
    ) -> Result<Vec<u8>, Error> {
        let info = self.table(DataTable::IntegratedSystemInfo, (2, 2))?;
        let objects = self.table(DataTable::DisplayObjects, (1, 4))?;
        let mut rom = self.rom.to_vec();
        let image = &mut rom[..self.image.len()];
        let (info, _) = SystemInfo::mut_from_prefix(&mut image[info])
            .map_err(|_| Error::Table("integrated system information size"))?;
        info.displays.paths = *paths;
        info.memory_type = memory.kind as u8;
        info.uma_channels = memory.channels;
        connectors(&mut image[objects], paths)?;
        image[CHECKSUM] = 0;
        image[CHECKSUM] = image.iter().fold(0u8, |sum, &b| sum.wrapping_sub(b));
        Ok(rom)
    }
}

/// One external display path (`atom_ext_display_path`): what a DDI drives.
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

/// What the integrated system information says of the displays outside
/// the SoC (`atom_external_display_connection_info`), 0x8c bytes.
#[repr(C)]
#[derive(FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
pub struct ExtDisplays {
    /// 0x00
    pub header: Header,
    /// 0x04
    _guid: [u8; 16],
    /// 0x14
    pub paths: [ExtPath; EXT_PATHS],
    /// 0x84: a checksum, the 3D stereo pin, the remote display
    /// configuration, the eDP-to-LVDS receiver, the DisplayPorts of fixed
    /// voltage swing and three reserved bytes.
    _tail: [u8; 8],
}

/// A DRAM type by its number in the integrated system information
/// (`atom_dmi_t17_mem_type_def`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MemoryType {
    Ddr5 = 0x22,
}

/// What the integrated system information says of the DRAM: the OS
/// driver's bandwidth model takes the channel width from the type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Memory {
    pub kind: MemoryType,
    pub channels: u8,
}

/// The integrated system information, version 2.2
/// (`atom_integrated_system_info_v2_2`), through its external displays:
/// 0x10c of its 0x400 bytes.
#[repr(C)]
#[derive(FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
struct SystemInfo {
    /// 0x00
    _header: Header,
    /// 0x04: the capabilities of the video BIOS, the GPU and the CPU, the
    /// system configuration, the GPU clock's spread and the DP PHY
    /// override.
    _capabilities: [u8; 0x16],
    /// 0x1a: [`MemoryType`].
    memory_type: u8,
    /// 0x1b: the DRAM channels the UMA is on.
    uma_channels: u8,
    /// 0x1c: the HTC limits, the two eDP panels and reserved bytes.
    _panels: [u8; 0x64],
    /// 0x80
    displays: ExtDisplays,
}

/// The display object table, version 1.4
/// (`display_object_info_table_v1_4`), before its objects: 8 bytes.
#[repr(C)]
#[derive(FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
struct ObjectTable {
    /// 0x00
    _header: Header,
    /// 0x04: the device tags of every connector.
    supported_devices: U16,
    /// 0x06: how many objects follow.
    objects: u8,
    /// 0x07
    _reserved: u8,
}

/// One object of the display object table and its path to an encoder
/// (`atom_display_object_path_v2`), 16 bytes. A record offset is from the
/// table's start, 0 for none.
#[repr(C)]
#[derive(FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
struct Object {
    /// 0x00: [`ObjectId`].
    id: U16,
    /// 0x02: the object's records.
    records: U16,
    /// 0x04: the encoder next to the connector and the one behind it.
    _encoders: [U16; 2],
    /// 0x08: the first encoder's records.
    encoder_records: U16,
    /// 0x0a
    _ext_encoder_records: U16,
    /// 0x0c: `ATOM_DEVICE_*_SUPPORT`.
    device_tag: U16,
    /// 0x0e
    _priority: [u8; 2],
}

const _: () = {
    assert!(size_of::<RomHeader>() == 0x22);
    assert!(size_of::<ExtDisplays>() == 0x8c);
    assert!(size_of::<SystemInfo>() == 0x10c);
    assert!(size_of::<ObjectTable>() == 8);
    assert!(size_of::<Object>() == 16);
};

/// What a record list holds (`atom_common_record_header`'s type).
#[derive(Debug, Clone, Copy)]
#[repr(u8)]
enum RecordKind {
    /// A connector's DDC or AUX line.
    I2c = 1,
    /// A connector's hot-plug input.
    Hpd = 2,
    EncoderCaps = 0x14,
}

/// The record type that ends a list. It may be the list's last byte, with
/// no size behind it.
const END_OF_RECORDS: u8 = 0xff;

/// A record's type and size (`atom_common_record_header`); the size
/// includes these two bytes.
#[repr(C)]
#[derive(FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
struct RecordHeader {
    kind: u8,
    size: u8,
}

/// An I2C record (`atom_i2c_record`) or an HPD record
/// (`atom_hpd_int_record`) through the ID a path gives it.
#[repr(C)]
#[derive(FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
struct IdRecord {
    _header: RecordHeader,
    /// The line or pin, as the LUTs of the table's miscellaneous object
    /// number them.
    id: u8,
}

/// An encoder capability record (`atom_encoder_caps_record`).
#[repr(C)]
#[derive(FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
struct EncoderCapsRecord {
    _header: RecordHeader,
    /// [`EncoderCaps`].
    caps: U32,
}

const RECORDS: Error = Error::Table("display object records");

/// The first record of `kind` in the list at `list` of `records` as `T`,
/// if the list has one before it ends. The list and the record lie
/// inside `records`.
fn record<T: FromBytes + IntoBytes + KnownLayout>(
    records: &mut [u8],
    list: usize,
    kind: RecordKind,
) -> Result<Option<&mut T>, Error> {
    let mut offset = list;
    loop {
        let rest = records.get(offset..).ok_or(RECORDS)?;
        if rest.first() == Some(&END_OF_RECORDS) {
            return Ok(None);
        }
        let (header, _) = RecordHeader::ref_from_prefix(rest).map_err(|_| RECORDS)?;
        let size = usize::from(header.size);
        if header.kind == kind as u8 {
            let record = records
                .get_mut(offset..)
                .and_then(|rest| rest.get_mut(..size))
                .ok_or(RECORDS)?;
            let (record, _) = T::mut_from_prefix(record).map_err(|_| RECORDS)?;
            return Ok(Some(record));
        }
        // A record of no size ends a list too.
        if size == 0 {
            return Ok(None);
        }
        offset += size;
    }
}

/// The ID of a line or pin `index` in a LUT that counts from `base`; 0xff
/// is none, which is ID 0.
fn lut(index: u8, base: u8) -> Result<u8, Error> {
    match index {
        0xff => Ok(0),
        _ => index.checked_add(base).ok_or(Error::Path),
    }
}

/// The placeholder rewrite in the display object table `table`. Every
/// connector object `0x3n15` takes path n-1: its device tag, connector
/// ID, AUX (0x90 + index) and HPD (1 + index) records and encoder
/// capabilities; a path with tag 0 or 0xffff removes it. The supported
/// devices are the connectors' tags.
fn connectors(table: &mut [u8], paths: &[ExtPath; EXT_PATHS]) -> Result<(), Error> {
    let size = Error::Table("display object table size");
    let (head, objects) = ObjectTable::mut_from_prefix(table).map_err(|_| size)?;
    let count = usize::from(head.objects);
    let (objects, records) =
        <[Object]>::mut_from_prefix_with_elems(objects, count).map_err(|_| size)?;
    // The records follow the objects; their offsets count from the table.
    let first_record = size_of::<ObjectTable>() + count * size_of::<Object>();
    let list = |offset: U16| match usize::from(offset.get()) {
        0 => Ok(None),
        offset => offset.checked_sub(first_record).map(Some).ok_or(RECORDS),
    };
    let mut supported = 0;
    for object in objects {
        let id = LocalRegisterCopy::<u16, ObjectId::Register>::new(object.id.get());
        if !id.matches_all(ObjectId::KIND::Connector) {
            continue;
        }
        if !id.matches_all(ObjectId::ID::Placeholder) {
            supported |= object.device_tag.get();
            continue;
        }
        let path = usize::from(id.read(ObjectId::ENUM))
            .checked_sub(1)
            .and_then(|index| paths.get(index))
            .ok_or(Error::Table("placeholder connector"))?;
        let (id, tag) = match path.device_tag.get() {
            0 | 0xffff => (0, 0),
            tag => (path.connector.get(), tag),
        };
        object.device_tag = tag.into();
        object.id = id.into();
        if tag == 0 {
            continue;
        }
        supported |= tag;
        // The LUT the misc object 0x7103 carries is 0x90 + index for AUX
        // and 1 + index for HPD, which the GOP falls back to as well. An
        // HPD record is set only behind an AUX record.
        if let Some(list) = list(object.records)?
            && let Some(aux) = record::<IdRecord>(records, list, RecordKind::I2c)?
        {
            aux.id = lut(path.aux, 0x90)?;
            if let Some(hpd) = record::<IdRecord>(records, list, RecordKind::Hpd)? {
                hpd.id = lut(path.hpd, 1)?;
            }
        }
        if let Some(list) = list(object.encoder_records)?
            && let Some(record) =
                record::<EncoderCapsRecord>(records, list, RecordKind::EncoderCaps)?
        {
            record.caps = encoder_caps(record.caps.get(), path.caps.get()).into();
        }
    }
    head.supported_devices = supported.into();
    Ok(())
}

/// A field of a path's capabilities, the field of an encoder capability
/// record it goes into, and whether the path has it as a disable.
type EncoderCap = (
    Field<u32, PathCaps::Register>,
    Field<u32, EncoderCaps::Register>,
    bool,
);
const ENCODER_CAPS: [EncoderCap; 10] = [
    (PathCaps::HBR2_DISABLE, EncoderCaps::HBR2, true),
    (PathCaps::HBR3_DISABLE, EncoderCaps::HBR3, true),
    (PathCaps::USB_C, EncoderCaps::USB_C, false),
    (PathCaps::HDMI20_DISABLE, EncoderCaps::HDMI_6GBPS, true),
    (PathCaps::DP2, EncoderCaps::DP2, false),
    (PathCaps::UHBR10, EncoderCaps::UHBR10, false),
    (PathCaps::UHBR13_5, EncoderCaps::UHBR13_5, false),
    (PathCaps::UHBR20, EncoderCaps::UHBR20, false),
    (PathCaps::HDMI_FRL, EncoderCaps::HDMI_FRL, false),
    (PathCaps::DPIA, EncoderCaps::DPIA, false),
];

fn encoder_caps(record: u32, path: u32) -> u32 {
    ENCODER_CAPS
        .iter()
        .fold(record, |record, &(from, to, disable)| {
            let value = from.read(path);
            let value = if disable { !value & from.mask } else { value };
            to.val(value).modify(record)
        })
}
