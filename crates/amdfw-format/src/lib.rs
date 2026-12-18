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

use core::ops::Range;
use directory::{BiosEntry, Directory, Entry, ImageSlot, Ish, Levels, PspEntry};
use efs::{BiosDirectorySlot, Efs};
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
    /// No image slot header of the profile's PSP ID.
    NoImageSlot,
    /// More than one entry of a kind that must be unique.
    Duplicate(u8),
}

/// Format policy, not board wiring or a bag of CPU-family conditionals.
/// New platforms can supply their own profile without changing the reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    pub bios: BiosDirectorySlot,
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
    /// Siena's (SP6) boot ROM: the Family 19h BIOS directory slot, but only
    /// bit 0 of the EFS generation word must be clear; its vendor images
    /// keep bit 1 set (FFFFFFFEh), which Milan's mask rejects. No combo
    /// identity: combo images must name theirs explicitly.
    pub const SIENA: Self = Self {
        bios: BiosDirectorySlot::Family19h,
        generation_mask: 1,
        psp_id: None,
        chip_id: None,
        legacy_offsets: true,
        apob_nv_alias: false,
    };

    /// Genoa's (SP5) boot ROM: the Family 19h BIOS directory slot, only
    /// bit 0 of the EFS generation word clear (AMD's tools write
    /// FFFFFFFEh), and no Milan combo identity.
    pub const GENOA: Self = Self {
        bios: BiosDirectorySlot::Family19h,
        generation_mask: 1,
        psp_id: None,
        chip_id: None,
        legacy_offsets: true,
        apob_nv_alias: false,
    };

    /// Turin's (SP5, Family 1Ah) boot ROM: the Family 19h BIOS directory
    /// slot with EFS generation bits 2..=4 clear (`0x1c`; V241 writes
    /// `0xffffffe3`).
    pub const TURIN: Self = Self {
        bios: BiosDirectorySlot::Family19h,
        generation_mask: 0x1c,
        psp_id: None,
        chip_id: None,
        legacy_offsets: true,
        apob_nv_alias: false,
    };

    pub const fn for_slot(bios: BiosDirectorySlot) -> Self {
        let (generation_mask, psp_id) = match bios {
            BiosDirectorySlot::Family17hModel00 => (0, Some(0xbc09_0000)),
            BiosDirectorySlot::Family17hModel10 => (0, Some(0xbc0a_0000)),
            BiosDirectorySlot::Family17hModel30 => (1, Some(0xbc0b_0000)),
            BiosDirectorySlot::Family19h => (3, Some(0xbc0b_0d00)),
            // Phoenix: its image slot headers carry this PSP ID.
            BiosDirectorySlot::PspLevel2 => (1, Some(0xbc0d_0400)),
        };
        Self {
            bios,
            generation_mask,
            psp_id,
            chip_id: None,
            legacy_offsets: true,
            apob_nv_alias: matches!(bios, BiosDirectorySlot::Family17hModel10),
        }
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
        let mode = match (encoded >> 62) as u8 {
            0 => directory_mode,
            entry => entry,
        };
        let address = encoded & !(3u64 << 62);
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
    pub fn bios_directories_checked(
        &self,
        slot: BiosDirectorySlot,
    ) -> Result<Levels<'a, BiosEntry>, Error> {
        let flash = self.with_profile(Profile {
            bios: slot,
            ..self.profile
        });
        if slot == BiosDirectorySlot::PspLevel2 {
            return flash
                .bios_table(flash.psp_directories()?.boot())?
                .ok_or(Error::MissingDirectory);
        }
        let (_, efs) = flash.efs_checked()?;
        let pointer = efs.bios_directory(slot).ok_or(Error::MissingDirectory)?;
        Levels::read_checked(flash, flash.resolve(pointer, 0, 0)?)
    }
    /// The BIOS directory the PSP directory `psp` points to (its unique
    /// [`directory::psp::BIOS_TABLE`] entry), a `$BHD` with its level 2 or
    /// a lone `$BL2`; `None` without one.
    pub fn bios_table(
        &self,
        psp: Directory<'a, PspEntry>,
    ) -> Result<Option<Levels<'a, BiosEntry>>, Error> {
        let mut entries = psp
            .entries
            .iter()
            .filter(|e| e.kind == directory::psp::BIOS_TABLE);
        let Some(entry) = entries.next() else {
            return Ok(None);
        };
        if entries.next().is_some() {
            return Err(Error::Duplicate(directory::psp::BIOS_TABLE));
        }
        let range = psp.range(entry)?;
        let level =
            usize::from(self.bytes[range.start..].starts_with(&directory::BIOS_LEVEL2_COOKIE));
        let level1 = Directory::<BiosEntry>::read_checked(*self, range.start, level)?;
        if level1.table().len() > range.len() {
            return Err(Error::Truncated(range.start));
        }
        let level2 = match level {
            0 => level1.level2_checked()?,
            _ if level1
                .entries
                .iter()
                .any(|e| e.kind == directory::bios::LEVEL2) =>
            {
                return Err(Error::NestedLevel2);
            }
            _ => None,
        };
        Ok(Some(Levels { level1, level2 }))
    }
    /// The PSP level 2s the image slot headers of the PSP level 1 `level1`
    /// select, in entry order. The headers' level 2 pointers are flash
    /// offsets.
    pub fn image_slots(
        &self,
        level1: Directory<'a, PspEntry>,
    ) -> impl Iterator<Item = Result<ImageSlot<'a>, Error>> + use<'a> {
        let flash = *self;
        level1
            .entries
            .iter()
            .filter(|e| {
                matches!(
                    e.kind,
                    directory::psp::RECOVERY_A | directory::psp::RECOVERY_B
                )
            })
            .map(move |entry| {
                let ish_offset = flash.resolve(
                    entry.address.get(),
                    level1.header.address_mode(),
                    level1.offset,
                )?;
                let ish = Ish::read_checked(flash, ish_offset)?;
                let level2 = flash.resolve(ish.level2.get().into(), 1, 0)?;
                Ok(ImageSlot {
                    kind: entry.kind,
                    ish_offset,
                    ish,
                    level2: Directory::read_checked(flash, level2, 1)?,
                })
            })
    }
    /// The PSP directories at `offset` the boot ROM boots: level 1 and the
    /// level 2 it points to, either directly or, from Phoenix on, through
    /// the image slot header of the profile's PSP ID with the highest
    /// priority (A before its recovery copy B).
    fn booted_psp(&self, offset: usize) -> Result<Levels<'a, PspEntry>, Error> {
        let levels = Levels::read_checked(*self, offset)?;
        let mut slots = self.image_slots(levels.level1).peekable();
        if slots.peek().is_none() {
            return Ok(levels);
        }
        if levels.level2.is_some() {
            return Err(Error::UnsupportedTopology(directory::psp::LEVEL2));
        }
        let mine = |slot: &ImageSlot<'_>| {
            self.profile
                .psp_id
                .is_some_and(|id| slot.ish.psp_id.get() & 0xffff_ff00 == id & 0xffff_ff00)
        };
        let mut booted: Option<ImageSlot<'a>> = None;
        for slot in slots {
            let slot = slot?;
            if mine(&slot) && booted.is_none_or(|b| slot.ish.priority.get() > b.ish.priority.get())
            {
                booted = Some(slot);
            }
        }
        let slot = booted.ok_or(Error::NoImageSlot)?;
        Ok(Levels {
            level1: levels.level1,
            level2: Some(slot.level2),
        })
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
    pub fn psp_directories(&self) -> Result<Levels<'a, PspEntry>, Error> {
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
                    0 => self
                        .profile
                        .psp_id
                        .is_some_and(|id| e.id & 0xffff_ff00 == id & 0xffff_ff00),
                    1 => self.profile.chip_id == Some(e.id),
                    _ => false,
                });
                let entry = matches.next().ok_or(Error::ComboSelection)?;
                if matches.next().is_some() {
                    return Err(Error::ComboSelection);
                }
                self.booted_psp(self.resolve(entry.directory, 0, offset)?)
            }
            None => self.booted_psp(offset),
        }
    }
    /// Check every reachable PSP and BIOS table/file before preserving only
    /// `kept` bytes. The replacement reset slot is the sole permitted exception.
    /// EFS ancillary blobs (IMC, GEC, xHCI, Promontory) have no length; one is
    /// kept when it starts below the lowest directory, which bounds it, and
    /// refused otherwise.
    pub fn validate_prefix(
        &self,
        slot: BiosDirectorySlot,
        kept: usize,
        reset: Option<Range<usize>>,
    ) -> Result<(), Error> {
        if kept > self.bytes.len() {
            return Err(Error::Truncated(kept));
        }
        let whole = kept == self.bytes.len();
        self.visit(slot, |range, extent| match extent {
            Extent::Ancillary {
                pointer,
                bounded: false,
            } if !whole => Err(Error::AncillaryPointer(pointer)),
            Extent::File {
                bios: true,
                kind: directory::bios::RESET_IMAGE,
            } if reset.as_ref() == Some(&range) => Ok(()),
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
    /// checked) included. An extent may be visited more than once.
    pub fn visit(
        &self,
        slot: BiosDirectorySlot,
        mut f: impl FnMut(Range<usize>, Extent) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let f = &mut f;
        let (offset, efs) = self.efs_checked()?;
        f(offset..offset + size_of::<Efs>(), Extent::Efs)?;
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
        .try_fold(usize::MAX, |lowest, offset| {
            Ok::<_, Error>(lowest.min(offset?))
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
                let bounded = blob < lowest_directory;
                let end = if bounded {
                    lowest_directory
                } else {
                    self.bytes.len()
                };
                f(blob..end, Extent::Ancillary { pointer, bounded })?;
            }
        }
        let bios = self.bios_directories_checked(slot)?;
        for dir in bios.iter() {
            Self::visit_bios_directory(dir, f)?;
        }
        // Other populated BIOS slots remain reachable from the retained EFS.
        // Use this EFS, not another generation's first accepted probe.
        for other in [
            BiosDirectorySlot::Family17hModel00,
            BiosDirectorySlot::Family17hModel10,
            BiosDirectorySlot::Family17hModel30,
            BiosDirectorySlot::Family19h,
        ] {
            if other == slot {
                continue;
            }
            if let Some(pointer) = efs.bios_directory(other) {
                let flash = self.with_profile(Profile {
                    bios: other,
                    apob_nv_alias: Profile::for_slot(other).apob_nv_alias,
                    ..self.profile
                });
                for dir in
                    Levels::<BiosEntry>::read_checked(flash, flash.resolve(pointer, 0, 0)?)?.iter()
                {
                    Self::visit_bios_directory(dir, f)?;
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
                    f(combo.extent(), Extent::Combo)?;
                    for entry in combo.entries() {
                        self.visit_psp(self.resolve(entry.directory, 0, offset)?, f)?;
                    }
                }
                None => self.visit_psp(offset, f)?,
            }
        }
        Ok(())
    }
    fn visit_bios_directory(
        dir: Directory<'a, BiosEntry>,
        f: &mut impl FnMut(Range<usize>, Extent) -> Result<(), Error>,
    ) -> Result<(), Error> {
        f(dir.extent()?, Extent::Directory { bios: true })?;
        for entry in dir.entries {
            if !entry.has_data() {
                continue;
            }
            if entry.kind == directory::bios::RESET_IMAGE && (!entry.reset() || !entry.copy()) {
                return Err(Error::ResetFlags);
            }
            f(
                dir.range(entry)?,
                Extent::File {
                    bios: true,
                    kind: entry.kind,
                },
            )?;
        }
        Ok(())
    }
    fn visit_psp(
        &self,
        offset: usize,
        f: &mut impl FnMut(Range<usize>, Extent) -> Result<(), Error>,
    ) -> Result<(), Error> {
        for dir in Levels::<PspEntry>::read_checked(*self, offset)?.iter() {
            self.visit_psp_directory(dir, f)?;
            // Both image slots stay bootable: A and its recovery copy B.
            for slot in self.image_slots(dir) {
                let slot = slot?;
                f(
                    slot.ish_offset..slot.ish_offset + size_of::<Ish>(),
                    Extent::ImageSlot,
                )?;
                self.visit_psp_directory(slot.level2, f)?;
            }
        }
        Ok(())
    }
    fn visit_psp_directory(
        &self,
        dir: Directory<'a, PspEntry>,
        f: &mut impl FnMut(Range<usize>, Extent) -> Result<(), Error>,
    ) -> Result<(), Error> {
        f(dir.extent()?, Extent::Directory { bios: false })?;
        for entry in dir.entries {
            if !entry.has_data() {
                continue;
            }
            f(
                dir.range(entry)?,
                Extent::File {
                    bios: false,
                    kind: entry.kind,
                },
            )?;
            if entry.kind == directory::psp::BIOS_TABLE
                && let Some(bios) = self.bios_table(dir)?
            {
                for bios in bios.iter() {
                    Self::visit_bios_directory(bios, f)?;
                }
            }
        }
        Ok(())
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
    /// A PSP combo directory.
    Combo,
    /// A PSP or BIOS directory with its allocation.
    Directory {
        bios: bool,
    },
    /// An image slot header.
    ImageSlot,
    /// The data of a PSP or BIOS directory entry of type `kind`.
    File {
        bios: bool,
        kind: u8,
    },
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

#[cfg(test)]
extern crate std;
#[cfg(test)]
mod tests;
