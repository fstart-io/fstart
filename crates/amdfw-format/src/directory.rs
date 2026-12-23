// SPDX-License-Identifier: MIT OR Apache-2.0
//! Directory wire layouts, checked traversal and the table writer (AMD
//! #55758); packing policy lives in its caller.
use crate::{Error, Flash};
use core::ops::Range;
use tock_registers::fields::FieldValue;
use tock_registers::{LocalRegisterCopy, register_bitfields};
use zerocopy::little_endian::{U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

pub const PSP_COOKIE: [u8; 4] = *b"$PSP";
pub const PSP_LEVEL2_COOKIE: [u8; 4] = *b"$PL2";
pub const BIOS_COOKIE: [u8; 4] = *b"$BHD";
pub const BIOS_LEVEL2_COOKIE: [u8; 4] = *b"$BL2";
pub mod psp {
    pub const NVRAM: u8 = 0x04;
    pub const SOFT_FUSE: u8 = 0x0b;
    pub const SEV_DATA: u8 = 0x38;
    pub const LEVEL2: u8 = 0x40;
    pub const RECOVERY_A: u8 = 0x48;
    pub const BIOS_TABLE: u8 = 0x49;
    pub const RECOVERY_B: u8 = 0x4a;
    pub const VERSTAGE: u8 = 0x52;
    pub const VERSTAGE_SIGNATURE: u8 = 0x53;
    pub const RPMC_NVRAM: u8 = 0x54;
}
pub mod bios {
    pub const RTM_PUBKEY: u8 = 0x05;
    pub const SIGNATURE: u8 = 0x07;
    pub const APCB: u8 = 0x60;
    pub const APOB: u8 = 0x61;
    pub const RESET_IMAGE: u8 = 0x62;
    pub const APOB_NV: u8 = 0x63;
    pub const PMU_INSTRUCTIONS: u8 = 0x64;
    pub const PMU_DATA: u8 = 0x65;
    pub const MICROCODE: u8 = 0x66;
    pub const APCB_BACKUP: u8 = 0x68;
    pub const MP2_CONFIG: u8 = 0x6a;
    pub const SHARED_MEMORY: u8 = 0x6b;
    pub const LEVEL2: u8 = 0x70;
}
register_bitfields![u32,
    Info0 [
        BLOCKS OFFSET(0) NUMBITS(10) [],
        MODE OFFSET(29) NUMBITS(2) [],
        VERSION OFFSET(31) NUMBITS(1) []
    ],
    Info1 [
        BLOCKS OFFSET(0) NUMBITS(16) [],
        HEADER_KIB OFFSET(20) NUMBITS(4) [],
        MODE OFFSET(24) NUMBITS(2) []
    ]
];
register_bitfields![u8,
    /// The flags of a BIOS directory entry (+0x02, 8 bits).
    pub BiosFlags [
        /// The reset image: x86 starts at its end.
        RESET OFFSET(0) NUMBITS(1) [],
        /// The PSP copies the file to its destination.
        COPY OFFSET(1) NUMBITS(1) [],
        READ_ONLY OFFSET(2) NUMBITS(1) [],
        /// The flash holds the file compressed.
        COMPRESSED OFFSET(3) NUMBITS(1) [],
        /// The entry among those of its type.
        INSTANCE OFFSET(4) NUMBITS(4) []
    ]
];
register_bitfields![u64,
    /// The address of a directory entry (PSP entry +0x08, BIOS entry
    /// +0x08; 64 bits).
    pub Address [
        /// An address or an offset, as the mode says.
        LOCATION OFFSET(0) NUMBITS(62) [],
        /// The mode of this entry alone, which an entry of a
        /// table-relative directory may have.
        MODE OFFSET(62) NUMBITS(2) [
            /// Its table's.
            Inherited = 0,
            Flash = 1,
            Table = 2,
            Slot = 3
        ]
    ]
];
/// What the addresses of a directory's entries are relative to (AMD
/// #55758): the mode of the table, in its header. An entry of a
/// table-relative directory may have another of its own
/// ([`Address::MODE`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressMode {
    /// An address of the flash's mapping below 4 GiB.
    Physical = 0,
    /// An offset into the flash.
    Flash = 1,
    /// An offset from the table of the entry's directory.
    Table = 2,
    /// An offset into the image slot.
    Slot = 3,
}
impl AddressMode {
    /// The mode in the two-bit field of a header.
    const fn from_field(field: u32) -> Self {
        match field {
            0 => Self::Physical,
            1 => Self::Flash,
            2 => Self::Table,
            _ => Self::Slot,
        }
    }
}
#[derive(Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
pub struct Header {
    pub cookie: [u8; 4],
    pub checksum: U32,
    pub count: U32,
    pub additional: U32,
}
impl Header {
    pub fn version(&self) -> u8 {
        (self.additional.get() >> 31) as u8
    }
    pub fn address_mode(&self) -> AddressMode {
        AddressMode::from_field(if self.version() == 0 {
            LocalRegisterCopy::<u32, Info0::Register>::new(self.additional.get()).read(Info0::MODE)
        } else {
            LocalRegisterCopy::<u32, Info1::Register>::new(self.additional.get()).read(Info1::MODE)
        })
    }
    pub fn directory_size(&self) -> usize {
        let blocks = if self.version() == 0 {
            LocalRegisterCopy::<u32, Info0::Register>::new(self.additional.get())
                .read(Info0::BLOCKS)
        } else {
            LocalRegisterCopy::<u32, Info1::Register>::new(self.additional.get())
                .read(Info1::BLOCKS)
        };
        blocks as usize * 4096
    }
}
#[derive(Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
pub struct PspEntry {
    pub kind: u8,
    pub subprogram: u8,
    pub attributes: [u8; 2],
    pub size: U32,
    pub address: U64,
}
impl PspEntry {
    pub fn new(kind: u8, subprogram: u8, instance: u8, size: u32, address: u64) -> Self {
        Self {
            kind,
            subprogram,
            attributes: [instance << 3, 0],
            size: size.into(),
            address: address.into(),
        }
    }
    /// The SPI ROM the PSP reads the file from.
    pub fn rom_id(&self) -> u8 {
        self.attributes[0] & 3
    }
    pub fn writable(&self) -> bool {
        self.attributes[0] & 4 != 0
    }
}
#[derive(Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
pub struct BiosEntry {
    pub kind: u8,
    pub region: u8,
    pub flags: u8,
    pub subprogram: u8,
    pub size: U32,
    pub source: U64,
    pub destination: U64,
}
impl BiosEntry {
    pub const RESET: u8 = BiosFlags::RESET::SET.value;
    pub const COPY: u8 = BiosFlags::COPY::SET.value;
    pub const READ_ONLY: u8 = BiosFlags::READ_ONLY::SET.value;
    pub const COMPRESSED: u8 = BiosFlags::COMPRESSED::SET.value;
    pub fn new(
        kind: u8,
        subprogram: u8,
        instance: u8,
        flags: u8,
        size: u32,
        source: u64,
        destination: u64,
    ) -> Self {
        Self {
            kind,
            region: 0,
            flags: flags | BiosFlags::INSTANCE.val(instance).value,
            subprogram,
            size: size.into(),
            source: source.into(),
            destination: destination.into(),
        }
    }
    fn flags(&self) -> LocalRegisterCopy<u8, BiosFlags::Register> {
        LocalRegisterCopy::new(self.flags)
    }
    /// Set and clear the flags `flags` names; the others stay.
    pub fn modify_flags(&mut self, flags: FieldValue<u8, BiosFlags::Register>) {
        self.flags = flags.modify(self.flags);
    }
    /// The source without the entry's own mode: an address or an offset.
    pub fn location(&self) -> u64 {
        LocalRegisterCopy::<u64, Address::Register>::new(self.source.get()).read(Address::LOCATION)
    }
    /// Set the fields of the source `source` names; the others stay.
    pub fn modify_source(&mut self, source: FieldValue<u64, Address::Register>) {
        self.source.set(source.modify(self.source.get()));
    }
    pub fn reset(&self) -> bool {
        self.flags().is_set(BiosFlags::RESET)
    }
    pub fn copy(&self) -> bool {
        self.flags().is_set(BiosFlags::COPY)
    }
    pub fn read_only(&self) -> bool {
        self.flags().is_set(BiosFlags::READ_ONLY)
    }
    pub fn compressed(&self) -> bool {
        self.flags().is_set(BiosFlags::COMPRESSED)
    }
    /// Whether the PSP loads the file of `other` as it loads this entry's:
    /// the same size to the same destination, with the same flags, region
    /// and subprogram. The instance, which tells the entries of a type
    /// apart, may differ.
    pub fn loads_as(&self, other: &Self) -> bool {
        let treatment = |entry: &Self| {
            let mut flags = entry.flags();
            flags.modify(BiosFlags::INSTANCE::CLEAR);
            flags.get()
        };
        treatment(self) == treatment(other)
            && self.size == other.size
            && self.destination == other.destination
            && self.subprogram == other.subprogram
            && self.region == other.region
    }
    /// The SPI ROM the PSP reads the file from.
    pub fn rom_id(&self) -> u8 {
        self.subprogram >> 3 & 3
    }
    /// Where the PSP copies the file, `u64::MAX` for nowhere; the APOB
    /// entry has only this.
    pub fn destination(&self) -> u64 {
        self.destination.get()
    }
}
const _: () = {
    assert!(size_of::<Header>() == 16);
    assert!(size_of::<PspEntry>() == 16);
    assert!(size_of::<BiosEntry>() == 24);
};
/// The level of a directory: what the EFS, a combo directory or a PSP
/// directory's BIOS table entry names is a level 1, which may name a
/// level 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    One,
    Two,
}
impl Level {
    /// The cookie of a directory of `E` entries of this level.
    const fn cookie<E: Entry>(self) -> [u8; 4] {
        let [level1, level2] = E::COOKIES;
        match self {
            Self::One => level1,
            Self::Two => level2,
        }
    }
}
pub trait Entry: FromBytes + KnownLayout + Immutable + Unaligned {
    /// The cookies of a level 1 and of a level 2 directory.
    const COOKIES: [[u8; 4]; 2];
    const LEVEL2: u8;
    fn kind(&self) -> u8;
    fn size(&self) -> u32;
    fn source(&self) -> u64;
    fn instance(&self) -> u8;
    fn subprogram(&self) -> u8;
    fn has_data(&self) -> bool {
        !matches!(self.size(), 0 | u32::MAX) && !matches!(self.source(), 0 | u64::MAX)
    }
    fn apob_nv(&self) -> bool {
        false
    }
    /// The flash holds the file compressed, behind a [`FileHeader`]; the
    /// entry's size is the inflated one.
    fn compressed(&self) -> bool {
        false
    }
}

/// The header of a PSP firmware file that has one: a compressed BIOS file
/// (zlib after the header) or a signed file (its body, then a signature).
#[derive(Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
pub struct FileHeader {
    pub reserved: [u8; 0x10],
    /// [`Self::SIGNED`] in a signed file.
    pub magic: [u8; 4],
    /// The size of the body after the header.
    pub body_size: U32,
    pub reserved2: [u8; 0xe8],
}
const _: () = assert!(size_of::<FileHeader>() == 0x100);
impl FileHeader {
    pub const SIGNED: [u8; 4] = *b"$PS1";
    /// The header of `file` and its body, `None` if `file` is shorter than
    /// the header says.
    pub fn split(file: &[u8]) -> Option<(&Self, &[u8])> {
        let (header, rest) = Self::ref_from_prefix(file).ok()?;
        Some((header, rest.get(..header.body_size.get() as usize)?))
    }
}
impl Entry for PspEntry {
    const COOKIES: [[u8; 4]; 2] = [PSP_COOKIE, PSP_LEVEL2_COOKIE];
    const LEVEL2: u8 = psp::LEVEL2;
    fn kind(&self) -> u8 {
        self.kind
    }
    fn size(&self) -> u32 {
        self.size.get()
    }
    fn source(&self) -> u64 {
        self.address.get()
    }
    fn instance(&self) -> u8 {
        (self.attributes[0] >> 3) & 15
    }
    fn subprogram(&self) -> u8 {
        self.subprogram
    }
    fn has_data(&self) -> bool {
        self.kind != psp::SOFT_FUSE && !matches!(self.size(), 0 | u32::MAX)
    }
}
impl Entry for BiosEntry {
    const COOKIES: [[u8; 4]; 2] = [BIOS_COOKIE, BIOS_LEVEL2_COOKIE];
    const LEVEL2: u8 = bios::LEVEL2;
    fn kind(&self) -> u8 {
        self.kind
    }
    fn size(&self) -> u32 {
        self.size.get()
    }
    fn source(&self) -> u64 {
        self.source.get()
    }
    fn instance(&self) -> u8 {
        self.flags().read(BiosFlags::INSTANCE)
    }
    fn subprogram(&self) -> u8 {
        self.subprogram & 7
    }
    fn apob_nv(&self) -> bool {
        self.kind == bios::APOB_NV
    }
    fn compressed(&self) -> bool {
        BiosEntry::compressed(self)
    }
}

pub struct Directory<'a, E> {
    pub offset: usize,
    pub header: &'a Header,
    pub entries: &'a [E],
    table: &'a [u8],
    flash: Flash<'a>,
}
impl<E> Copy for Directory<'_, E> {}
impl<E> Clone for Directory<'_, E> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<'a, E: Entry> Directory<'a, E> {
    pub fn read(flash: Flash<'a>, offset: usize, level: Level) -> Option<Self> {
        Self::read_checked(flash, offset, level).ok()
    }
    pub fn read_checked(flash: Flash<'a>, offset: usize, level: Level) -> Result<Self, Error> {
        let bytes = flash
            .bytes()
            .get(offset..)
            .ok_or(Error::Truncated(offset))?;
        let (header, rest) =
            Header::ref_from_prefix(bytes).map_err(|_| Error::Truncated(offset))?;
        if header.cookie != level.cookie::<E>() {
            return Err(Error::Cookie(offset));
        }
        // v1 still stores entries immediately after the 16-byte fixed header;
        // HEADER_KIB describes the header allocation, not an entries offset.
        let (entries, _) = <[E]>::ref_from_prefix_with_elems(rest, header.count.get() as usize)
            .map_err(|_| Error::Truncated(offset))?;
        let table = &bytes[..size_of::<Header>() + size_of_val(entries)];
        if fletcher32(&table[8..]) != header.checksum.get() {
            return Err(Error::Checksum(offset));
        }
        let directory = Self {
            offset,
            header,
            entries,
            table,
            flash,
        };
        directory.extent()?;
        Ok(directory)
    }
    /// The directory at `offset`, of whichever level its cookie says.
    pub fn read_either(flash: Flash<'a>, offset: usize) -> Result<(Level, Self), Error> {
        let level = match flash.bytes().get(offset..) {
            Some(bytes) if bytes.starts_with(&Level::Two.cookie::<E>()) => Level::Two,
            _ => Level::One,
        };
        Ok((level, Self::read_checked(flash, offset, level)?))
    }
    pub fn table(&self) -> &'a [u8] {
        self.table
    }
    /// Allocation extent, including files/padding described by dir_size.
    pub fn extent(&self) -> Result<Range<usize>, Error> {
        let end = self
            .offset
            .checked_add(self.header.directory_size().max(self.table.len()))
            .filter(|&e| e <= self.flash.bytes().len())
            .ok_or(Error::Truncated(self.offset))?;
        Ok(self.offset..end)
    }
    pub fn range(&self, entry: &E) -> Result<Range<usize>, Error> {
        let source = entry.source();
        let start = if entry.apob_nv()
            && self.flash.profile.apob_nv_alias
            && (0xff00_0000..1u64 << 32).contains(&source)
        {
            self.flash
                .origin
                .checked_add((source - 0xff00_0000) as usize)
                .ok_or(Error::Address(source))?
        } else {
            self.flash
                .resolve(source, self.header.address_mode() as u8, self.offset)?
        };
        let bytes = self.flash.bytes();
        let size = if entry.compressed() {
            let (_, body) = bytes
                .get(start..)
                .and_then(FileHeader::split)
                .ok_or(Error::Address(source))?;
            size_of::<FileHeader>() + body.len()
        } else {
            entry.size() as usize
        };
        let end = start
            .checked_add(size)
            .filter(|&e| e <= bytes.len())
            .ok_or(Error::Address(source))?;
        Ok(start..end)
    }
    pub fn data(&self, entry: &E) -> Result<&'a [u8], Error> {
        Ok(&self.flash.bytes()[self.range(entry)?])
    }
    pub fn level2_checked(&self) -> Result<Option<Self>, Error> {
        let mut entries = self.entries.iter().filter(|e| e.kind() == E::LEVEL2);
        let Some(entry) = entries.next() else {
            return Ok(None);
        };
        if entries.next().is_some() {
            return Err(Error::DuplicateLevel2);
        }
        let range = self.range(entry)?;
        let offset = range.start;
        let level2 = Self::read_checked(self.flash, offset, Level::Two)?;
        if offset + level2.table.len() > range.end {
            return Err(Error::Truncated(offset));
        }
        if level2.entries.iter().any(|e| e.kind() == E::LEVEL2) {
            return Err(Error::NestedLevel2);
        }
        Ok(Some(level2))
    }
    pub fn files(&self, _flash: Flash<'a>) -> impl Iterator<Item = (&'a E, &'a [u8])> + use<'a, E> {
        let dir = *self;
        self.entries
            .iter()
            .filter(|e| e.has_data())
            .filter_map(move |entry| Some((entry, dir.data(entry).ok()?)))
    }
}
pub struct Levels<'a, E> {
    pub level1: Directory<'a, E>,
    pub level2: Option<Directory<'a, E>>,
}
impl<'a, E: Entry> Levels<'a, E> {
    pub fn read(flash: Flash<'a>, offset: usize) -> Option<Self> {
        Self::read_checked(flash, offset).ok()
    }
    pub fn read_checked(flash: Flash<'a>, offset: usize) -> Result<Self, Error> {
        let level1 = Directory::read_checked(flash, offset, Level::One)?;
        let level2 = level1.level2_checked()?;
        Ok(Self { level1, level2 })
    }
    pub fn boot(&self) -> Directory<'a, E> {
        self.level2.unwrap_or(self.level1)
    }
    pub fn iter(&self) -> impl Iterator<Item = Directory<'a, E>> + use<'a, E> {
        core::iter::once(self.level1).chain(self.level2)
    }
    /// L2 first, then L1: the order the PSP and AGESA look files up in.
    fn lookup_order(&self) -> impl Iterator<Item = Directory<'a, E>> + use<'a, E> {
        self.level2.into_iter().chain(core::iter::once(self.level1))
    }
    /// The first entry of `kind` matching `instance` and `subprogram` when
    /// given, L2 first, with its directory.
    pub fn find(
        &self,
        kind: u8,
        instance: Option<u8>,
        subprogram: Option<u8>,
    ) -> Option<(Directory<'a, E>, &'a E)> {
        find(self.lookup_order(), kind, instance, subprogram)
    }
    /// Every entry of `kind` of the first level that has one, L2 first
    /// (e.g. all microcode instances).
    pub fn all(&self, kind: u8) -> impl Iterator<Item = (Directory<'a, E>, &'a E)> + use<'a, E> {
        all(self.lookup_order(), kind)
    }
}

/// The first entry of `kind` matching `instance` and `subprogram` when
/// given in `directories`, which are in lookup order, with its directory.
fn find<'a, E: Entry + 'a>(
    mut directories: impl Iterator<Item = Directory<'a, E>>,
    kind: u8,
    instance: Option<u8>,
    subprogram: Option<u8>,
) -> Option<(Directory<'a, E>, &'a E)> {
    directories.find_map(|dir| {
        dir.entries
            .iter()
            .find(|e| {
                e.kind() == kind
                    && instance.is_none_or(|i| e.instance() == i)
                    && subprogram.is_none_or(|s| e.subprogram() == s)
            })
            .map(|e| (dir, e))
    })
}

/// Every entry of `kind` of the first of `directories`, which are in lookup
/// order, that has one.
fn all<'a, E: Entry + 'a, I: Iterator<Item = Directory<'a, E>>>(
    mut directories: I,
    kind: u8,
) -> impl Iterator<Item = (Directory<'a, E>, &'a E)> + use<'a, E, I> {
    directories
        .find(|d| d.entries.iter().any(|e| e.kind() == kind))
        .into_iter()
        .flat_map(move |d| {
            d.entries
                .iter()
                .filter(move |e| e.kind() == kind)
                .map(move |e| (d, e))
        })
}

/// The BIOS directories a PSP boots from. What the EFS names is a level 1;
/// what a PSP directory names ([`psp::BIOS_TABLE`]) is a level 1 or a
/// level 2 alone.
pub enum BiosDirectories<'a> {
    /// A level 1 and the level 2 it names, if it names one.
    Levels(Levels<'a, BiosEntry>),
    /// A level 2 no level 1 names.
    Level2(Directory<'a, BiosEntry>),
}
impl<'a> BiosDirectories<'a> {
    pub fn level1(&self) -> Option<Directory<'a, BiosEntry>> {
        match self {
            Self::Levels(levels) => Some(levels.level1),
            Self::Level2(_) => None,
        }
    }
    pub fn level2(&self) -> Option<Directory<'a, BiosEntry>> {
        match self {
            Self::Levels(levels) => levels.level2,
            Self::Level2(level2) => Some(*level2),
        }
    }
    /// The directory the PSP boots from: the level 2 if there is one.
    pub fn boot(&self) -> Directory<'a, BiosEntry> {
        match self {
            Self::Levels(levels) => levels.boot(),
            Self::Level2(level2) => *level2,
        }
    }
    pub fn iter(&self) -> impl Iterator<Item = Directory<'a, BiosEntry>> + use<'a> {
        self.level1().into_iter().chain(self.level2())
    }
    /// L2 first, then L1: the order the PSP and AGESA look files up in.
    fn lookup_order(&self) -> impl Iterator<Item = Directory<'a, BiosEntry>> + use<'a> {
        self.level2().into_iter().chain(self.level1())
    }
    /// [`Levels::find`].
    pub fn find(
        &self,
        kind: u8,
        instance: Option<u8>,
        subprogram: Option<u8>,
    ) -> Option<(Directory<'a, BiosEntry>, &'a BiosEntry)> {
        find(self.lookup_order(), kind, instance, subprogram)
    }
    /// [`Levels::all`].
    pub fn all(
        &self,
        kind: u8,
    ) -> impl Iterator<Item = (Directory<'a, BiosEntry>, &'a BiosEntry)> + use<'a> {
        all(self.lookup_order(), kind)
    }
}

impl<'a> Directory<'a, PspEntry> {
    /// The BIOS directories this PSP directory names (its unique
    /// [`psp::BIOS_TABLE`] entry); `None` without one.
    pub fn bios_directories(&self) -> Result<Option<BiosDirectories<'a>>, Error> {
        let mut entries = self.entries.iter().filter(|e| e.kind == psp::BIOS_TABLE);
        let Some(entry) = entries.next() else {
            return Ok(None);
        };
        if entries.next().is_some() {
            return Err(Error::Duplicate(psp::BIOS_TABLE));
        }
        let range = self.range(entry)?;
        let (level, directory) = Directory::<BiosEntry>::read_either(self.flash, range.start)?;
        if directory.table.len() > range.len() {
            return Err(Error::Truncated(range.start));
        }
        Ok(Some(match level {
            Level::One => BiosDirectories::Levels(Levels {
                level1: directory,
                level2: directory.level2_checked()?,
            }),
            Level::Two if directory.entries.iter().any(|e| e.kind == bios::LEVEL2) => {
                return Err(Error::NestedLevel2);
            }
            Level::Two => BiosDirectories::Level2(directory),
        }))
    }
    /// The image slots this PSP level 1 names
    /// ([`psp::RECOVERY_A`]/[`psp::RECOVERY_B`]), in entry order.
    pub fn image_slots(&self) -> impl Iterator<Item = Result<ImageSlot<'a>, Error>> + use<'a> {
        let level1 = *self;
        self.entries
            .iter()
            .filter(|e| matches!(e.kind, psp::RECOVERY_A | psp::RECOVERY_B))
            .map(move |entry| {
                let flash = level1.flash;
                let ish_offset = flash.resolve(
                    entry.address.get(),
                    level1.header.address_mode() as u8,
                    level1.offset,
                )?;
                Ok(ImageSlot {
                    ish_offset,
                    ish: Ish::read_checked(flash, ish_offset)?,
                    flash: flash.without_slot(),
                })
            })
    }
    /// Refuse a level 2 that names a further level or image slots: the
    /// boot ROM takes those from a level 1, and what a PSP makes of them in
    /// a level 2 is not known.
    pub(crate) fn leaf(&self) -> Result<(), Error> {
        let nested =
            |e: &&PspEntry| matches!(e.kind, psp::LEVEL2 | psp::RECOVERY_A | psp::RECOVERY_B);
        match self.entries.iter().find(nested) {
            Some(entry) if entry.kind == psp::LEVEL2 => Err(Error::NestedLevel2),
            Some(entry) => Err(Error::UnsupportedTopology(entry.kind)),
            None => Ok(()),
        }
    }
}

/// An image slot header (ISH, AMD #55758): what a PSP level 1
/// [`psp::RECOVERY_A`]/[`psp::RECOVERY_B`] entry points to on the SoCs that
/// boot through one. The boot ROM boots the PSP level 2 of the valid header
/// of its PSP ID with the highest priority; the other one is the recovery
/// copy.
#[derive(Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
pub struct Ish {
    /// Fletcher-32 of the rest of the header.
    pub checksum: U32,
    pub priority: U32,
    pub update_retries: U32,
    pub glitch_retries: u8,
    pub reserved: [u8; 3],
    /// The PSP level 2, as a flash offset.
    pub level2: U32,
    pub psp_id: U32,
    pub slot_max_size: U32,
    pub reserved2: U32,
}
const _: () = assert!(size_of::<Ish>() == 32);
impl Ish {
    pub fn read_checked(flash: Flash<'_>, offset: usize) -> Result<&Ish, Error> {
        let bytes = flash
            .bytes()
            .get(offset..)
            .and_then(|bytes| bytes.get(..size_of::<Ish>()))
            .ok_or(Error::Truncated(offset))?;
        let ish = Ish::ref_from_bytes(bytes).map_err(|_| Error::Truncated(offset))?;
        if fletcher32(&bytes[size_of::<U32>()..]) != ish.checksum.get() {
            return Err(Error::Checksum(offset));
        }
        Ok(ish)
    }
}

/// An image slot of a PSP level 1: the header one of its recovery entries
/// names.
#[derive(Clone, Copy)]
pub struct ImageSlot<'a> {
    ish_offset: usize,
    pub ish: &'a Ish,
    /// The view the slot's directories are read through. It has no slot
    /// origin, whatever the view of the level 1 has: what a slot-relative
    /// address (mode 3) in an image slot is relative to no image has
    /// shown, so such an entry is refused rather than resolved against
    /// an origin meant for something else.
    flash: Flash<'a>,
}
impl<'a> ImageSlot<'a> {
    /// Where the header is.
    pub fn extent(&self) -> Range<usize> {
        self.ish_offset..self.ish_offset + size_of::<Ish>()
    }
    /// The PSP level 2 the header selects, which its pointer names by
    /// flash offset.
    pub fn level2(&self) -> Result<Directory<'a, PspEntry>, Error> {
        let offset = self.flash.resolve(self.ish.level2.get().into(), 1, 0)?;
        let level2 = Directory::read_checked(self.flash, offset, Level::Two)?;
        level2.leaf()?;
        Ok(level2)
    }
}

pub const PSP_COMBO_COOKIE: [u8; 4] = *b"2PSP";
pub const BIOS_COMBO_COOKIE: [u8; 4] = *b"2BHD";
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
struct ComboHeader {
    cookie: [u8; 4],
    checksum: U32,
    count: U32,
    mode: U32,
    reserved: [u8; 16],
}
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
struct RawComboEntry {
    select: U32,
    id: U32,
    directory: U64,
}
pub struct Combo<'a> {
    offset: usize,
    entries: &'a [RawComboEntry],
}
pub struct ComboEntry {
    pub id_select: u32,
    pub id: u32,
    pub directory: u64,
}
impl<'a> Combo<'a> {
    /// The combo PSP directory at `offset`, `None` if there is none.
    pub fn read(flash: Flash<'a>, offset: usize) -> Result<Option<Self>, Error> {
        Self::read_cookie(flash, offset, PSP_COMBO_COOKIE)
    }
    /// The combo BIOS directory at `offset`, `None` if there is none.
    pub fn read_bios(flash: Flash<'a>, offset: usize) -> Result<Option<Self>, Error> {
        Self::read_cookie(flash, offset, BIOS_COMBO_COOKIE)
    }
    fn read_cookie(
        flash: Flash<'a>,
        offset: usize,
        cookie: [u8; 4],
    ) -> Result<Option<Self>, Error> {
        let bytes = flash
            .bytes()
            .get(offset..)
            .ok_or(Error::Truncated(offset))?;
        if bytes.get(..4) != Some(&cookie) {
            return Ok(None);
        }
        let (header, rest) =
            ComboHeader::ref_from_prefix(bytes).map_err(|_| Error::Truncated(offset))?;
        if header.mode.get() > 1 {
            return Err(Error::ComboSelection);
        }
        let (entries, _) =
            <[RawComboEntry]>::ref_from_prefix_with_elems(rest, header.count.get() as usize)
                .map_err(|_| Error::Truncated(offset))?;
        let end = size_of::<ComboHeader>() + size_of_val(entries);
        if fletcher32(&bytes[8..end]) != header.checksum.get() {
            return Err(Error::Checksum(offset));
        }
        Ok(Some(Self { offset, entries }))
    }
    pub fn extent(&self) -> Range<usize> {
        self.offset..self.offset + size_of::<ComboHeader>() + size_of_val(self.entries)
    }
    pub fn entries(&self) -> impl Iterator<Item = ComboEntry> + '_ {
        self.entries.iter().map(|e| ComboEntry {
            id_select: e.select.get(),
            id: e.id.get(),
            directory: e.directory.get(),
        })
    }
}

/// Write a directory table to the start of `out`: the header (`cookie`,
/// the entry count, `additional`), `entries` and the Fletcher-32 over all
/// but the cookie and the checksum. Returns the table's length, `None` if
/// `out` is too short.
pub fn write_table<E: IntoBytes + Immutable>(
    out: &mut [u8],
    cookie: [u8; 4],
    additional: u32,
    entries: &[E],
) -> Option<usize> {
    let table = out.get_mut(..size_of::<Header>() + size_of_val(entries))?;
    let (header, rest) = Header::mut_from_prefix(table).ok()?;
    *header = Header {
        cookie,
        checksum: 0.into(),
        count: u32::try_from(entries.len()).ok()?.into(),
        additional: additional.into(),
    };
    rest.copy_from_slice(entries.as_bytes());
    seal(table);
    Some(table.len())
}

/// Store the checksum of the table `table` (header and entries).
fn seal(table: &mut [u8]) {
    let sum = fletcher32(&table[8..]);
    table[4..8].copy_from_slice(&sum.to_le_bytes());
}

/// Change a checked table, then recompute its checksum. Callers retain
/// responsibility for the semantic validity of their modified entries.
pub fn modify_entries<E: Entry + IntoBytes>(
    image: &mut [u8],
    offset: usize,
    mut change: impl FnMut(&mut E),
) -> Option<()> {
    let (_, directory) = Directory::<E>::read_either(Flash::new(image), offset).ok()?;
    let len = directory.table().len();
    let bytes = image.get_mut(offset..offset + len)?;
    let (header, rest) = Header::mut_from_prefix(bytes).ok()?;
    let (entries, _) = <[E]>::mut_from_prefix_with_elems(rest, header.count.get() as usize).ok()?;
    entries.iter_mut().for_each(&mut change);
    seal(bytes);
    Some(())
}

/// Fletcher-32 over little-endian 16-bit words, folded every 359 words
/// (the directory checksum).
pub fn fletcher32(bytes: &[u8]) -> u32 {
    let fold = |x: u32| (x & 0xffff) + (x >> 16);
    let (a, b) = bytes
        .chunks(718)
        .fold((0xffff_u32, 0xffff_u32), |(a, b), block| {
            let (a, b) = block
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&w| u32::from(u16::from_le_bytes(w)))
                .fold((a, b), |(a, b), w| (a + w, b + a + w));
            (fold(a), fold(b))
        });
    fold(b) << 16 | fold(a)
}
