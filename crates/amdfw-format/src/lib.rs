// SPDX-License-Identifier: MIT OR Apache-2.0
//! AMD firmware image inspection and validation, independent of silicon drivers
//! and packing policy. Based on AMD #55758 and the SP3 reverse engineering;
//! the reader of the firmware (SP3) and of the host tools alike.
//!
//! A flash view has an explicit image origin, physical mapping and optional
//! recovery-slot origin. Directory address modes are never inferred from an
//! address's magnitude except for the documented legacy offset convention.
#![no_std]

pub mod anchor;
pub mod apcb;
pub mod directory;
pub mod efs;
pub mod microcode;
pub mod soc;

pub use soc::Soc;

use core::ops::Range;
use directory::{Address, BiosDirectories, BiosEntry, Directory, Entry, Levels, PspEntry};
use efs::{BiosDirectorySlot, Efs};
use tock_registers::LocalRegisterCopy;
use zerocopy::FromBytes;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    NoEfs,
    MissingDirectory,
    Truncated(usize),
    Cookie(usize),
    Checksum(usize),
    Address(u64),
    AddressMode(u8),
    DuplicateLevel2,
    NestedLevel2,
    ComboSelection,
    UnsupportedTopology(u8),
    OutsidePrefix {
        start: usize,
        end: usize,
    },
    AncillaryPointer(u32),
    ResetFlags,
    /// No image slot header of the SoC's PSP ID.
    NoImageSlot,
    /// More than one entry of a kind that must be unique.
    Duplicate(u8),
    /// The directory tables, counted once for every way the image leads to
    /// them, are larger than the image.
    TableBudget,
}

/// Where the PSP of a SoC finds its BIOS directories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(untagged)
)]
pub enum BiosSource {
    /// Where this pointer of the EFS says.
    Efs(BiosDirectorySlot),
    /// Where the PSP level 2 of the image slot it boots says.
    ImageSlots(ImageSlots),
}
impl From<BiosDirectorySlot> for BiosSource {
    fn from(slot: BiosDirectorySlot) -> Self {
        Self::Efs(slot)
    }
}
impl From<ImageSlots> for BiosSource {
    fn from(slots: ImageSlots) -> Self {
        Self::ImageSlots(slots)
    }
}

/// The image slots of a SoC that boots through them. Its EFS has no BIOS
/// directory: the PSP level 1 names image slot headers
/// ([`directory::Ish`]), the boot ROM boots the PSP level 2 of the header
/// with the SoC's PSP ID and the highest priority, and that level 2 names
/// the BIOS directory ([`directory::psp::BIOS_TABLE`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "kebab-case", deny_unknown_fields)
)]
pub struct ImageSlots {
    /// The SoC's PSP ID, which selects among the image slots.
    pub psp_id: u32,
}
impl ImageSlots {
    /// Whether a header with PSP ID `id` is for this SoC.
    fn selects(self, id: u32) -> bool {
        same_psp(self.psp_id, id)
    }
}

/// Whether `a` and `b` are the PSP ID of one SoC: the same but for the
/// revision, which selecting a directory ignores.
const fn same_psp(a: u32, b: u32) -> bool {
    const REVISION: u32 = 0xff;
    (a ^ b) & !REVISION == 0
}

/// Format policy, not board wiring or a bag of CPU-family conditionals.
/// New platforms can supply their own profile without changing the reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    /// Bits the boot ROM requires clear in EFS +0x24; zero for Gen1.
    pub generation_mask: u32,
    /// Explicit ID for `2PSP` combo selection. No guessing the first entry.
    pub psp_id: Option<u32>,
    /// Family ID used only by combo entries whose id_select is 1.
    pub chip_id: Option<u32>,
    /// Some vendor Gen1/Gen2 mode-0 directories contain image offsets.
    pub legacy_offsets: bool,
    /// Picasso's APOB-NV uses the fixed 16-MiB mapping even on smaller parts.
    pub apob_nv_alias: bool,
}
impl Profile {
    /// Siena's (SP6) boot ROM, which takes the BIOS directory of the
    /// Family 19h slot: only bit 0 of the EFS generation word must be
    /// clear; its vendor images keep bit 1 set (FFFFFFFEh), which Milan's
    /// mask rejects. No combo identity: combo images must name theirs
    /// explicitly.
    pub const SIENA: Self = Self {
        generation_mask: 1,
        psp_id: None,
        chip_id: None,
        legacy_offsets: true,
        apob_nv_alias: false,
    };

    /// Genoa's (SP5) boot ROM, which takes the BIOS directory of the
    /// Family 19h slot: only bit 0 of the EFS generation word clear (AMD's
    /// tools write FFFFFFFEh), and no Milan combo identity.
    pub const GENOA: Self = Self {
        generation_mask: 1,
        psp_id: None,
        chip_id: None,
        legacy_offsets: true,
        apob_nv_alias: false,
    };

    /// Turin's (SP5, Family 1Ah) boot ROM, which takes the BIOS directory
    /// of the Family 19h slot, with EFS generation bits 2..=4 clear
    /// (`0x1c`; V241 writes `0xffffffe3`).
    pub const TURIN: Self = Self {
        generation_mask: 0x1c,
        psp_id: None,
        chip_id: None,
        legacy_offsets: true,
        apob_nv_alias: false,
    };

    /// The boot ROM of the SoC generation whose BIOS directory is in the
    /// EFS slot `bios`.
    pub const fn for_slot(bios: BiosDirectorySlot) -> Self {
        let (generation_mask, psp_id) = match bios {
            BiosDirectorySlot::Family17hModel00 => (0, Some(0xbc09_0000)),
            BiosDirectorySlot::Family17hModel10 => (0, Some(0xbc0a_0000)),
            BiosDirectorySlot::Family17hModel30 => (1, Some(0xbc0b_0000)),
            BiosDirectorySlot::Family19h => (3, Some(0xbc0b_0d00)),
        };
        Self {
            generation_mask,
            psp_id,
            chip_id: None,
            legacy_offsets: true,
            apob_nv_alias: matches!(bios, BiosDirectorySlot::Family17hModel10),
        }
    }

    /// The boot ROM of a SoC that finds its BIOS directories as `bios`
    /// says. One that boots through image slots reads a second generation
    /// EFS (generation bit 0 clear), as every SoC since Family 17h Models
    /// 30h does, and has the PSP ID of its image slots.
    pub const fn for_source(bios: BiosSource) -> Self {
        match bios {
            BiosSource::Efs(slot) => Self::for_slot(slot),
            BiosSource::ImageSlots(slots) => Self {
                generation_mask: 1,
                psp_id: Some(slots.psp_id),
                chip_id: None,
                legacy_offsets: true,
                apob_nv_alias: false,
            },
        }
    }

    /// Whether `id` is this profile's PSP ID, of whatever revision.
    fn has_psp_id(&self, id: u32) -> bool {
        self.psp_id.is_some_and(|mine| same_psp(mine, id))
    }
}

/// A view of a whole image. `origin` selects a firmware region in a larger
/// ROM; addresses relative to the image start at that origin, not at byte 0.
#[derive(Clone, Copy)]
pub struct Flash<'a> {
    bytes: &'a [u8],
    pub origin: usize,
    pub physical_base: u64,
    pub slot_origin: Option<usize>,
    pub profile: Profile,
}
impl<'a> Flash<'a> {
    /// Legacy top-mapped flash, retained for the existing Gen1 callers.
    pub const fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            origin: 0,
            physical_base: (1u64 << 32).saturating_sub(bytes.len() as u64),
            slot_origin: None,
            profile: Profile::for_slot(BiosDirectorySlot::Family17hModel00),
        }
    }
    /// Explicit mapping for SP3, multi-image ROMs and recovery partitions.
    pub const fn region(
        bytes: &'a [u8],
        origin: usize,
        physical_base: u64,
        profile: Profile,
    ) -> Self {
        Self {
            bytes,
            origin,
            physical_base,
            slot_origin: None,
            profile,
        }
    }
    pub const fn with_profile(mut self, profile: Profile) -> Self {
        self.profile = profile;
        self
    }
    pub const fn with_slot(mut self, origin: usize) -> Self {
        self.slot_origin = Some(origin);
        self
    }
    /// The view without a slot origin: slot-relative addresses fail.
    pub(crate) const fn without_slot(mut self) -> Self {
        self.slot_origin = None;
        self
    }
    pub const fn bytes(&self) -> &'a [u8] {
        self.bytes
    }
    pub fn address(&self, offset: u32) -> u64 {
        self.physical_base + u64::from(offset)
    }
    pub fn offset(&self, address: u64) -> Option<usize> {
        self.resolve(address, 0, 0).ok()
    }
    pub fn get(&self, address: u64, size: u32) -> Option<&'a [u8]> {
        let start = self.offset(address)?;
        self.bytes.get(start..start.checked_add(size as usize)?)
    }
    /// Resolve an address with the effective mode (AMD #55758): the entry's
    /// own mode (bits 63:62) when set, else the directory's. Phoenix mode-2
    /// tables mix table-relative and flash-relative (mode 1) entries. Value
    /// entries are not addresses.
    pub fn resolve(&self, encoded: u64, directory_mode: u8, table: usize) -> Result<usize, Error> {
        let entry = LocalRegisterCopy::<u64, Address::Register>::new(encoded);
        let mode = match entry.read(Address::MODE) as u8 {
            0 => directory_mode,
            own => own,
        };
        let address = entry.read(Address::LOCATION);
        let raw = usize::try_from(address).map_err(|_| Error::Address(encoded))?;
        let offset = match mode {
            0 => {
                if (self.physical_base..1u64 << 32).contains(&address) {
                    self.origin
                        .checked_add((address - self.physical_base) as usize)
                } else if self.profile.legacy_offsets {
                    self.origin.checked_add(raw)
                } else {
                    None
                }
            }
            1 => self.origin.checked_add(raw),
            2 => table.checked_add(raw),
            3 => self
                .slot_origin
                .ok_or(Error::AddressMode(mode))?
                .checked_add(raw),
            _ => return Err(Error::AddressMode(mode)),
        }
        .filter(|&o| o < self.bytes.len())
        .ok_or(Error::Address(encoded))?;
        Ok(offset)
    }
    /// First EFS accepted by this profile, in boot-ROM probe order. The
    /// caller selects regions explicitly; this never silently takes another
    /// generation's EFS from the end of a multi-image ROM.
    pub fn efs_checked(&self) -> Result<(usize, &'a Efs), Error> {
        efs::PROBES
            .iter()
            .find_map(|&probe| {
                let available = self
                    .bytes
                    .len()
                    .checked_sub(self.origin)?
                    .min(efs::WINDOW as usize);
                let local = available
                    .checked_add(probe as usize)?
                    .checked_sub(efs::WINDOW as usize)?;
                let offset = self.origin.checked_add(local)?;
                let (efs, _) = Efs::ref_from_prefix(self.bytes.get(offset..)?).ok()?;
                (efs.signature.get() == efs::SIGNATURE
                    && efs.generation.get() & self.profile.generation_mask == 0)
                    .then_some((offset, efs))
            })
            .ok_or(Error::NoEfs)
    }
    pub fn efs(&self) -> Option<(usize, &'a Efs)> {
        self.efs_checked().ok()
    }
    /// The BIOS directories the EFS names in `slot`.
    pub fn bios_directories_checked(
        &self,
        slot: BiosDirectorySlot,
    ) -> Result<Levels<'a, BiosEntry>, Error> {
        let (_, efs) = self.efs_checked()?;
        let pointer = efs.bios_directory(slot).ok_or(Error::MissingDirectory)?;
        Levels::read_checked(*self, self.resolve(pointer, 0, 0)?)
    }
    pub fn bios_directories(&self, slot: BiosDirectorySlot) -> Option<Levels<'a, BiosEntry>> {
        self.bios_directories_checked(slot).ok()
    }
    pub fn bios_files(
        &self,
        slot: BiosDirectorySlot,
        kind: u8,
    ) -> impl Iterator<Item = &'a [u8]> + use<'a> {
        self.bios_directories(slot)
            .into_iter()
            .flat_map(move |levels| levels.all(kind))
            .filter(|(_, entry)| entry.has_data())
            .filter_map(|(dir, entry)| dir.data(entry).ok())
    }
    /// The PSP level 1 the EFS names, through the combo directory's entry
    /// for this profile if it names one, with the level 2 it names itself.
    fn psp_root(&self) -> Result<Levels<'a, PspEntry>, Error> {
        let (_, efs) = self.efs_checked()?;
        let pointer = efs.new_psp_directory.get();
        if matches!(pointer, 0 | u32::MAX) {
            return Err(Error::MissingDirectory);
        }
        let offset = self.resolve(pointer.into(), 0, 0)?;
        match directory::Combo::read(*self, offset)? {
            Some(combo) => {
                // Offline selection is by explicit identity, including on
                // root-key lookup-mode images. It is not key authentication.
                let mut matches = combo.entries().filter(|e| match e.id_select {
                    0 => self.profile.has_psp_id(e.id),
                    1 => self.profile.chip_id == Some(e.id),
                    _ => false,
                });
                let entry = matches.next().ok_or(Error::ComboSelection)?;
                if matches.next().is_some() {
                    return Err(Error::ComboSelection);
                }
                Levels::read_checked(*self, self.resolve(entry.directory, 0, offset)?)
            }
            None => Levels::read_checked(*self, offset),
        }
    }
    /// The PSP directories the boot ROM of a SoC without image slots
    /// boots. A level 1 that names image slots is for a SoC that boots
    /// through them ([`Self::image_slot_psp_directories`]); a level 2 that
    /// names them is refused, as [`Self::visit`] refuses it.
    pub fn psp_directories(&self) -> Result<Levels<'a, PspEntry>, Error> {
        let levels = self.psp_root()?;
        if let Some(slot) = levels.level1.entries.iter().find(|e| {
            matches!(
                e.kind,
                directory::psp::RECOVERY_A | directory::psp::RECOVERY_B
            )
        }) {
            return Err(Error::UnsupportedTopology(slot.kind));
        }
        if let Some(level2) = levels.level2 {
            level2.leaf()?;
        }
        Ok(levels)
    }
    /// The PSP directories the boot ROM of a SoC with `slots` boots: the
    /// level 1, which a combo directory names by the same PSP ID, and the
    /// level 2 of its image slot whose header has the SoC's PSP ID and the
    /// highest priority; of headers with the same priority, the one the
    /// level 1 lists first. A vendor's image gives the slot it boots the
    /// highest priority there is and the recovery copy a lower one, and
    /// lists the booted one first, so no image has shown what the boot ROM
    /// does with a tie. A slot whose header is damaged is passed over, as
    /// the boot ROM does: the other one is there for that. Only the level 2
    /// of the chosen slot is read.
    pub fn image_slot_psp_directories(
        &self,
        slots: ImageSlots,
    ) -> Result<Levels<'a, PspEntry>, Error> {
        let Levels { level1, level2 } = self
            .with_profile(Profile {
                psp_id: Some(slots.psp_id),
                ..self.profile
            })
            .psp_root()?;
        let mut booted: Option<directory::ImageSlot<'a>> = None;
        for slot in level1.image_slots().flatten() {
            if slots.selects(slot.ish.psp_id.get())
                && booted.is_none_or(|b| slot.ish.priority.get() > b.ish.priority.get())
            {
                booted = Some(slot);
            }
        }
        let slot = booted.ok_or(Error::NoImageSlot)?;
        if level2.is_some() {
            return Err(Error::UnsupportedTopology(directory::psp::LEVEL2));
        }
        Ok(Levels {
            level1,
            level2: Some(slot.level2()?),
        })
    }
    /// The BIOS directories the PSP of a SoC with `slots` boots from: the
    /// ones the PSP level 2 of its image slot names.
    pub fn image_slot_bios_directories(
        &self,
        slots: ImageSlots,
    ) -> Result<BiosDirectories<'a>, Error> {
        self.image_slot_psp_directories(slots)?
            .boot()
            .bios_directories()?
            .ok_or(Error::MissingDirectory)
    }
    /// The PSP directories the boot ROM of a SoC boots, whichever way it
    /// finds its BIOS directories (`bios`). For host tools: firmware calls
    /// the reader of its SoC.
    pub fn psp_directories_from(&self, bios: BiosSource) -> Result<Levels<'a, PspEntry>, Error> {
        match bios {
            BiosSource::Efs(_) => self.psp_directories(),
            BiosSource::ImageSlots(slots) => self.image_slot_psp_directories(slots),
        }
    }
    /// The BIOS directories the PSP of a SoC boots from, whichever way it
    /// finds them (`bios`). For host tools: firmware calls the reader of
    /// its SoC.
    pub fn bios_directories_from(&self, bios: BiosSource) -> Result<BiosDirectories<'a>, Error> {
        match bios {
            BiosSource::Efs(slot) => self
                .bios_directories_checked(slot)
                .map(BiosDirectories::Levels),
            BiosSource::ImageSlots(slots) => self.image_slot_bios_directories(slots),
        }
    }
    /// Check every reachable PSP and BIOS table/file before preserving only
    /// `kept` bytes. The replacement reset slot is the sole permitted exception.
    /// EFS ancillary blobs (IMC, GEC, xHCI, Promontory) have no length; one is
    /// kept when it starts below the lowest directory, which bounds it, and
    /// refused otherwise.
    pub fn validate_prefix(
        &self,
        bios: impl Into<BiosSource>,
        kept: usize,
        reset: Option<Range<usize>>,
    ) -> Result<(), Error> {
        if kept > self.bytes.len() {
            return Err(Error::Truncated(kept));
        }
        let whole = kept == self.bytes.len();
        self.visit(bios, |range, extent| match extent {
            Extent::Ancillary {
                pointer,
                bounded: false,
            } if !whole => Err(Error::AncillaryPointer(pointer)),
            Extent::BiosFile(directory::bios::RESET_IMAGE) if reset.as_ref() == Some(&range) => {
                Ok(())
            }
            _ if range.end > kept => Err(Error::OutsidePrefix {
                start: range.start,
                end: range.end,
            }),
            _ => Ok(()),
        })
    }
    /// Every extent of the image the PSP and the firmware it loads read,
    /// each with what it is: the EFS, its ancillary blobs, every PSP and
    /// BIOS directory reachable from it (all levels, combo branches, both
    /// image slots and every populated BIOS slot, not only the booted ones)
    /// and every file they describe, the reset images (whose flags are
    /// checked) included. The BIOS directories the PSP of a SoC that finds
    /// them as `bios` says boots from must be there.
    ///
    /// An extent may be visited more than once: once for every way the
    /// image leads to it. Tables that name each other can make those ways
    /// many more than the image has bytes, so the visit reads no more
    /// bytes of tables than that ([`Error::TableBudget`]), which is far
    /// more than a vendor's image asks for.
    pub fn visit(
        &self,
        bios: impl Into<BiosSource>,
        f: impl FnMut(Range<usize>, Extent) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let walk = &mut Walk {
            report: f,
            tables: self.bytes.len(),
        };
        let (offset, efs) = self.efs_checked()?;
        walk.report(offset..offset + size_of::<Efs>(), Extent::Efs)?;
        let lowest_directory = [
            efs.psp_directory,
            efs.new_psp_directory,
            efs.psp_backup_directory,
        ]
        .into_iter()
        .map(|p| p.get())
        .filter(|&p| !matches!(p, 0 | u32::MAX))
        .map(u64::from)
        .chain(
            [
                BiosDirectorySlot::Family17hModel00,
                BiosDirectorySlot::Family17hModel10,
                BiosDirectorySlot::Family17hModel30,
                BiosDirectorySlot::Family19h,
            ]
            .into_iter()
            .filter_map(|slot| efs.bios_directory(slot)),
        )
        .map(|pointer| self.resolve(pointer, 0, 0))
        .try_fold(None, |lowest: Option<usize>, offset| {
            let offset = offset?;
            Ok::<_, Error>(Some(lowest.map_or(offset, |lowest| lowest.min(offset))))
        })?;
        for pointer in [
            efs.imc,
            efs.gec,
            efs.xhci,
            efs.promontory,
            efs.lp_promontory,
            efs.promontory19,
        ] {
            let pointer = pointer.get();
            if !matches!(pointer, 0 | u32::MAX) {
                let blob = self.resolve(pointer.into(), 0, 0)?;
                // Only a directory that follows the blob bounds it.
                let directory = lowest_directory.filter(|&directory| blob < directory);
                walk.report(
                    blob..directory.unwrap_or(self.bytes.len()),
                    Extent::Ancillary {
                        pointer,
                        bounded: directory.is_some(),
                    },
                )?;
            }
        }
        let booted = match bios.into() {
            BiosSource::Efs(slot) => {
                for dir in self.bios_directories_checked(slot)?.iter() {
                    Self::visit_bios_directory(dir, walk)?;
                }
                Some(slot)
            }
            BiosSource::ImageSlots(slots) => {
                // Visited below, through the PSP directory that names them.
                self.image_slot_bios_directories(slots)?;
                None
            }
        };
        // Other populated BIOS slots remain reachable from the retained EFS.
        // Use this EFS, not another generation's first accepted probe.
        for other in [
            BiosDirectorySlot::Family17hModel00,
            BiosDirectorySlot::Family17hModel10,
            BiosDirectorySlot::Family17hModel30,
            BiosDirectorySlot::Family19h,
        ] {
            if Some(other) == booted {
                continue;
            }
            if let Some(pointer) = efs.bios_directory(other) {
                let flash = self.with_profile(Profile {
                    apob_nv_alias: Profile::for_slot(other).apob_nv_alias,
                    ..self.profile
                });
                let offset = flash.resolve(pointer, 0, 0)?;
                match directory::Combo::read_bios(flash, offset)? {
                    Some(combo) => {
                        walk.table(combo.extent(), Extent::Combo)?;
                        for entry in combo.entries() {
                            let offset = flash.resolve(entry.directory, 0, offset)?;
                            Self::visit_bios_levels(flash, offset, walk)?;
                        }
                    }
                    None => Self::visit_bios_levels(flash, offset, walk)?,
                }
            }
        }
        // Both PSP pointers, plus every combo branch, remain reachable after
        // overlay. Visit all of them, not just the selected CPU's branch.
        let pointers = [
            efs.psp_directory,
            efs.new_psp_directory,
            efs.psp_backup_directory,
        ];
        if pointers.iter().all(|p| matches!(p.get(), 0 | u32::MAX)) {
            return Err(Error::MissingDirectory);
        }
        for pointer in pointers {
            let pointer = pointer.get();
            if matches!(pointer, 0 | u32::MAX) {
                continue;
            }
            let offset = self.resolve(pointer.into(), 0, 0)?;
            match directory::Combo::read(*self, offset)? {
                Some(combo) => {
                    walk.table(combo.extent(), Extent::Combo)?;
                    for entry in combo.entries() {
                        self.visit_psp(self.resolve(entry.directory, 0, offset)?, walk)?;
                    }
                }
                None => self.visit_psp(offset, walk)?,
            }
        }
        Ok(())
    }
    fn visit_bios_levels(
        flash: Flash<'a>,
        offset: usize,
        walk: &mut Walk<impl FnMut(Range<usize>, Extent) -> Result<(), Error>>,
    ) -> Result<(), Error> {
        Levels::<BiosEntry>::read_checked(flash, offset)?
            .iter()
            .try_for_each(|dir| Self::visit_bios_directory(dir, walk))
    }
    fn visit_bios_directory(
        dir: Directory<'a, BiosEntry>,
        walk: &mut Walk<impl FnMut(Range<usize>, Extent) -> Result<(), Error>>,
    ) -> Result<(), Error> {
        walk.spend(dir.table().len())?;
        walk.report(dir.extent()?, Extent::BiosDirectory)?;
        for entry in dir.entries {
            if !entry.has_data() {
                continue;
            }
            if entry.kind == directory::bios::RESET_IMAGE && (!entry.reset() || !entry.copy()) {
                return Err(Error::ResetFlags);
            }
            walk.report(dir.range(entry)?, Extent::BiosFile(entry.kind))?;
        }
        Ok(())
    }
    fn visit_psp(
        &self,
        offset: usize,
        walk: &mut Walk<impl FnMut(Range<usize>, Extent) -> Result<(), Error>>,
    ) -> Result<(), Error> {
        let Levels { level1, level2 } = Levels::<PspEntry>::read_checked(*self, offset)?;
        Self::visit_psp_directory(level1, walk)?;
        let mut slots = level1.image_slots().peekable();
        match level2 {
            // As the boot ROM of a SoC with image slots refuses it.
            Some(_) if slots.peek().is_some() => {
                Err(Error::UnsupportedTopology(directory::psp::LEVEL2))
            }
            Some(level2) => {
                level2.leaf()?;
                Self::visit_psp_directory(level2, walk)
            }
            // Every image slot stays bootable: A and its recovery copy B.
            None => slots.try_for_each(|slot| {
                let slot = slot?;
                walk.table(slot.extent(), Extent::ImageSlot)?;
                Self::visit_psp_directory(slot.level2()?, walk)
            }),
        }
    }
    fn visit_psp_directory(
        dir: Directory<'a, PspEntry>,
        walk: &mut Walk<impl FnMut(Range<usize>, Extent) -> Result<(), Error>>,
    ) -> Result<(), Error> {
        walk.spend(dir.table().len())?;
        walk.report(dir.extent()?, Extent::PspDirectory)?;
        for entry in dir.entries {
            if !entry.has_data() {
                continue;
            }
            walk.report(dir.range(entry)?, Extent::PspFile(entry.kind))?;
        }
        // Also what an entry without a size names: the PSP that boots from
        // this directory reads it.
        if let Some(bios) = dir.bios_directories()? {
            for bios in bios.iter() {
                Self::visit_bios_directory(bios, walk)?;
            }
        }
        Ok(())
    }
}

/// A visit ([`Flash::visit`]): where its extents go, and the bytes of
/// tables it may still read.
struct Walk<F> {
    report: F,
    tables: usize,
}
impl<F: FnMut(Range<usize>, Extent) -> Result<(), Error>> Walk<F> {
    fn report(&mut self, range: Range<usize>, extent: Extent) -> Result<(), Error> {
        (self.report)(range, extent)
    }
    /// Account for `bytes` of a table the visit read.
    fn spend(&mut self, bytes: usize) -> Result<(), Error> {
        self.tables = self.tables.checked_sub(bytes).ok_or(Error::TableBudget)?;
        Ok(())
    }
    /// Report a table that is all of its extent.
    fn table(&mut self, range: Range<usize>, extent: Extent) -> Result<(), Error> {
        self.spend(range.len())?;
        self.report(range, extent)
    }
}

/// What an extent [`Flash::visit`] reports is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extent {
    Efs,
    /// An EFS ancillary blob (IMC, GEC, xHCI, Promontory) at EFS `pointer`.
    /// It has no length: one starting below the lowest directory is
    /// `bounded` by it, any other reaches to the end of the image.
    Ancillary {
        pointer: u32,
        bounded: bool,
    },
    /// A PSP or BIOS combo directory.
    Combo,
    /// A PSP directory with its allocation.
    PspDirectory,
    /// A BIOS directory with its allocation.
    BiosDirectory,
    /// An image slot header.
    ImageSlot,
    /// The data of a PSP directory entry of this type.
    PspFile(u8),
    /// The data of a BIOS directory entry of this type.
    BiosFile(u8),
}

/// Size of one flash half of a "Two 16M in 32MB" image (AMD #55758
/// §4.1.7).
pub const HALF_SIZE: usize = 16 << 20;

/// The FCH ROM2 window: the x86 view of the 16 MiB flash page below 4 GiB.
pub const ROM2_BASE: u64 = 0xff00_0000;

/// The flash half a boot ROM of `profile` boots: the first of `halves`
/// (offsets into `bytes`, searched in that order, lower first) whose EFS
/// it accepts, each half mapped below 4 GiB at `physical_base`.
pub fn booted_half(
    bytes: &[u8],
    physical_base: u64,
    profile: Profile,
    halves: &[usize],
) -> Option<usize> {
    halves.iter().copied().find(|&half| {
        half < bytes.len()
            && Flash::region(bytes, half, physical_base, profile)
                .efs_checked()
                .is_ok()
    })
}

/// The half a ROM window shows: the one half of the flash that reads like
/// the window. With none or both, nothing tells where it is, nor if the other
/// half is there but can't be read.
///
/// `alike(half, known)` is whether `half` reads like the window, with the
/// address mode that reads `known` like it; `None` if it could not be read.
/// `part_size` is in bytes: only that tells that there is no upper half.
pub fn shown_half(
    alike: impl Fn(usize, usize) -> Option<bool>,
    part_size: impl FnOnce() -> Option<u64>,
) -> Result<usize, &'static str> {
    let half = ([0, HALF_SIZE].into_iter())
        .find(|&half| alike(half, half) == Some(true))
        .ok_or("neither half of the flash reads as the booted one")?;
    match alike(HALF_SIZE - half, half) {
        Some(false) => Ok(half),
        Some(true) => Err("both halves of the flash read as the booted one"),
        None if half == 0 && part_size().is_some_and(|size| size <= HALF_SIZE as u64) => Ok(0),
        None => Err("the other half of the flash could not be read"),
    }
}

#[cfg(test)]
extern crate std;
#[cfg(test)]
mod tests;
