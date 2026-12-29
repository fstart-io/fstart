// SPDX-License-Identifier: MIT OR Apache-2.0
//! The AMD flash image of a PSP-booted stage: the PSP firmware (EFS, PSP
//! and BIOS directories, signed blobs), the stage as the BIOS reset image
//! (BIOS directory entry 0x62) the PSP copies to DRAM, and the FFS with the
//! payload, if the image has one. The PSP firmware is packed from blobs
//! ([`super::SingleLevelImage`], [`super::levels::TwoLevelImage`]) into a
//! native image fstart lays out completely, or, for a SoC whose image no
//! packer writes (Phoenix), kept byte for byte from a vendor image
//! ([`super::vendor`]). Paths are explicit build inputs, never discovered.
use super::{
    Blob, FlashRegion, Key, SingleLevelImage,
    levels::{self, Level, TwoLevelImage},
    vendor,
};
use crate::build_plan::FileBinding;
use fstart_amdfw_format::{
    BiosSource, Flash, Profile,
    anchor::{ANCHOR_SIZE, FlashAnchor},
    directory::{FileHeader, bios},
    efs::{BiosDirectorySlot, PROBES, SIGNATURE},
};
use fstart_ffs::slot_state::{SECTOR_SIZE, Slot, SlotLayout};
use serde::{Deserialize, Serialize};
use zerocopy::{FromZeros, IntoBytes};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileBlob {
    pub key: Key,
    /// Workspace-relative or absolute, exactly as supplied by the build owner.
    pub path: String,
    /// The directory levels of a two-level partition it is in.
    #[serde(default)]
    pub level: Level,
}

/// A directory entry without a file: erased flash the firmware writes, or a
/// value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixedEntry {
    /// A PSP directory entry, else a BIOS directory entry.
    pub psp: bool,
    pub key: Key,
    #[serde(default)]
    pub level: Level,
    pub content: Fixed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Fixed {
    /// This many bytes of erased flash.
    Erased(u32),
    Value(u64),
}

/// Explicit packaging inputs, not runtime silicon policy or vendor authentication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PspFiles {
    pub flash_size: u32,
    pub efs_offset: u32,
    pub partition_end: u32,
    /// The PSP's SPI read mode and speed (EFS); erased if absent.
    pub spi_read_mode: Option<u8>,
    pub spi_speed: Option<u8>,
    pub micron: bool,
    /// PSP entry 0x0b of a single-level partition. Two-level partitions
    /// have it among their `fixed` entries, in the levels they want it.
    pub soft_fuse: Option<u64>,
    /// `$PSP` + `$PL2` and `$BHD` + `$BL2` ([`TwoLevelImage`]) instead of
    /// Picasso's single level.
    #[serde(default)]
    pub two_level: bool,
    /// The EFS generation bits (+0x24) the SoC's boot ROM requires clear,
    /// if not those of its BIOS directory slot ([`Profile::for_slot`]).
    #[serde(default)]
    pub generation_mask: Option<u32>,
    /// The exact EFS word to write when specified by the firmware inventory.
    #[serde(default)]
    pub generation_word: Option<u32>,
    /// The board's eSPI configuration for the PSP (EFS +0x50, in its
    /// order), two-level partitions only.
    #[serde(default)]
    pub espi: Option<[u8; 4]>,
    pub psp: Vec<FileBlob>,
    pub bios: Vec<FileBlob>,
    #[serde(default)]
    pub fixed: Vec<FixedEntry>,
    pub apob_nv: Option<FlashRegion>,
    pub psp_nv: Option<FlashRegion>,
    /// The APCB instances, generated from the board's template.
    #[serde(default)]
    pub apcb: Option<ApcbFiles>,
    /// Unified APCB v2/v3 overlay applied to every APCB (`0x60`/`0x68`) of the
    /// partition before packing.
    #[serde(default, skip_serializing_if = "super::apcb::ApcbOverlay::is_empty")]
    pub apcb_overlay: super::apcb::ApcbOverlay,
    /// The microcode patches the FFS carries, if a table lists them apart
    /// from the BIOS directory ([`PspFiles::cpu_microcode`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub microcode: Vec<String>,
    /// Files the FFS carries as verified data assets (e.g. the video BIOS).
    #[serde(default)]
    pub assets: Vec<fstart_core::board::FileAsset>,
    /// Pack fstart's PSP user application ([`super::psp_app`]): the PSP of
    /// the board starts the x86 cores only after one ran.
    #[serde(default)]
    pub psp_app: bool,
}

/// The APCB instances of a board: one per RAM ID strap value, each the
/// board's template with the RAM-ID GPIOs and that ID's SPD injected
/// ([`super::apcb::inject`]). Paths as in [`FileBlob`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct ApcbFiles {
    /// The APCB with the GPIO and SPD sentinels.
    pub template: String,
    /// The four RAM-ID GPIOs (number, IOMUX, bank control) in bit order.
    pub gpio: [[u8; 3]; 4],
    /// The SPD of instance `n` (RAM ID `n`) for channel 0, DIMM 0: 512
    /// bytes, or their hex text.
    pub spds: Vec<String>,
    /// Channel 1, DIMM 0 has the same SPD.
    #[serde(default)]
    pub second_channel: bool,
    /// Clear the SPD's manufacturer bytes, as the board vendor does.
    #[serde(default)]
    pub strip_manufacturer: bool,
}
impl ApcbFiles {
    /// An APCB instance from the template and the SPD file's bytes.
    fn instance(&self, template: &[u8], spd: &[u8]) -> Result<Vec<u8>, String> {
        let spd: [u8; 512] = match spd.try_into() {
            Ok(binary) => binary,
            Err(_) => super::apcb::parse_spd_hex(
                std::str::from_utf8(spd).map_err(|_| "SPD is neither 512 bytes nor hex text")?,
            )?,
        };
        let second = self.second_channel.then_some(&spd);
        super::apcb::inject(
            template,
            self.gpio,
            [[Some(&spd), None], [second, None]],
            self.strip_manufacturer,
        )
    }
}

/// Where the PSP firmware comes from: blobs (`fbuild blobs`, `--donor`), or
/// a whole vendor image.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[expect(clippy::large_enum_variant, reason = "one variant per image step")]
pub enum Firmware {
    /// Blobs packed into a PSP partition, as the SoC and board tables
    /// ([`super::blobs`]) resolve them in a blob directory. With `reset_offset`
    /// the result is a whole native flash image: the partition, the reset
    /// image at that flash offset (outside the partition) and the FFS;
    /// without, only the partition, with the reset image inside it.
    Packed {
        files: PspFiles,
        reset_offset: Option<u32>,
    },
    /// The PSP firmware of the vendor flash image `image` (a path as in
    /// [`FileBlob`]), kept byte for byte ([`super::vendor`]), the FFS in
    /// its window. The reset image goes to flash offset `reset_offset` if
    /// the vendor's firmware leaves that free, else to the highest free
    /// range that fits it.
    Vendor { image: String, reset_offset: u32 },
}
/// The flash window the artefact of an earlier FFS image step occupies.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FfsWindow {
    /// The FFS image step whose artefact fills the window.
    pub step: String,
    pub offset: u32,
    pub size: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AmdAssembly {
    pub firmware: Firmware,
    pub ffs: Option<FfsWindow>,
    /// An RO/A or RO/A/B flash: `ffs` is RO's window, and each slot below it
    /// starts with a copy of the FFS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slots: Option<crate::x86_flash::X86SlotLayout>,
    /// The EFI settings store in a native image, outside the PSP partition and FFS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nvram: Option<FlashRegion>,
    /// Unit whose flat binary is the reset image.
    pub stage_unit: String,
    pub flash_size: u32,
    /// Where the SoC's PSP finds the BIOS directory. A packed partition
    /// has it in the EFS: no packer writes image slots.
    pub bios_directory: BiosSource,
    /// The reset image's size and the DRAM it is copied to.
    pub reset_size: u32,
    pub reset_destination: u64,
    /// The PSP output block destination (BIOS directory entry 0x61).
    pub apob_destination: u64,
    /// The PSP's shared DRAM (entry 0x6b), packed images only.
    pub shared_memory: Option<(u64, u32)>,
    /// How the PSP loads the reset image and reads the flash.
    #[serde(default)]
    pub psp: PspOptions,
}

/// How the PSP loads the reset image.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PspOptions {
    /// zlib-compress the reset image, which the PSP inflates to DRAM:
    /// it then reads the compressed stage instead of the whole region.
    pub compress_reset: bool,
}

/// The PSP's compressed image: a [`FileHeader`] with the compressed size,
/// then the zlib stream.
///
/// HARDWARE REQUIREMENT — DO NOT RAISE THE COMPRESSION LEVEL TO 9:
/// `miniz_oxide` at level 9 (`78 da`) intermittently emits valid zlib streams
/// that AMD Zeppelin's PSP decompressor hangs on before releasing x86 (verified
/// on Gigabyte MJ11-EC1: the exact same 2.3 MiB reset image hung before UART
/// when compressed at level 9, and booted immediately when re-compressed at
/// level 6). Standard zlib default level 6 (`78 9c`) matches coreboot's
/// `util/cbfstool/amdcompress.c` (`compress()`).
pub(super) fn amd_compress(data: &[u8]) -> Vec<u8> {
    let stream = miniz_oxide::deflate::compress_to_vec_zlib(data, 6);
    let mut header = FileHeader::new_zeroed();
    header.body_size.set(stream.len() as u32);
    [header.as_bytes(), &stream].concat()
}

/// The data of an `amdcompress` file, inflated to at most `limit` bytes.
pub(super) fn amd_decompress(file: &[u8], limit: usize) -> Option<Vec<u8>> {
    let (_, stream) = FileHeader::split(file)?;
    miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(stream, limit).ok()
}

/// A composed image.
#[derive(Debug)]
pub struct AmdImage {
    /// The flash offset of `bytes`: 0 for a whole flash image, the EFS for
    /// a packed PSP partition, which is NOT a flash image by itself.
    pub offset: u32,
    pub bytes: Vec<u8>,
    /// The BIOS directory the PSP boots from in the result.
    pub facts: BiosDirectoryFacts,
}
impl AmdImage {
    pub fn is_whole_flash(&self, flash_size: u32) -> bool {
        self.offset == 0 && self.bytes.len() == flash_size as usize
    }
}

/// BIOS directory entries the composition relies on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BiosDirectoryFacts {
    /// The flash offset of the EFS.
    pub efs: usize,
    pub reset_offset: u32,
    pub reset_size: u32,
    pub reset_destination: u64,
    pub apob_destination: u64,
}

/// Read the reset image (type 0x62) and APOB (type 0x61) entries of the
/// BIOS directory the PSP of a SoC that finds it as `bios` says boots from
/// in `image`: the level 1, or the level 2 it points to. The EFS, all
/// reachable PSP directories/blobs and non-reset BIOS files must lie within
/// `kept`, the bytes composition keeps. Every selected BIOS level must
/// agree on the reset image.
pub fn read_bios_directory(
    image: &[u8],
    kept: u32,
    bios: impl Into<BiosSource>,
) -> Result<BiosDirectoryFacts, String> {
    let bios = bios.into();
    read_bios_directory_as(image, kept, Profile::for_source(bios), bios)
}

/// Whether `slots` lie where the firmware takes them from the flash anchor,
/// which has only the first state sector and the size of a slot.
fn anchored(slots: &SlotLayout) -> bool {
    let sector = SECTOR_SIZE as u32;
    let (state, second) = slots.state_sectors();
    slots.extent(Slot::A).is_some_and(|a| {
        state.checked_add(sector) == Some(second)
            && second.checked_add(sector) == Some(a.offset)
            && (slots.extent(Slot::B)).is_none_or(|b| a.end() == Some(b.offset) && a.size == b.size)
    })
}

/// [`read_bios_directory`] as the boot ROM of `profile` reads the EFS.
fn read_bios_directory_as(
    image: &[u8],
    kept: u32,
    profile: Profile,
    bios: BiosSource,
) -> Result<BiosDirectoryFacts, String> {
    let flash = Flash::new(image).with_profile(profile);
    let (efs, _) = flash.efs_checked().map_err(|e| format!("EFS: {e:?}"))?;
    let levels = flash
        .bios_directories_from(bios)
        .map_err(|e| format!("BIOS directory: {e:?}"))?;
    let boot = levels.boot();
    let of = |kind| boot.entries.iter().filter(move |e| e.kind == kind);
    // A vendor image may carry the reset image as several instances; the
    // check below makes them all name the same one.
    let reset = of(bios::RESET_IMAGE)
        .next()
        .ok_or("missing BIOS reset image entry")?;
    let mut apobs = of(bios::APOB);
    let apob = apobs.next().ok_or("missing BIOS APOB entry")?;
    if apobs.next().is_some() {
        return Err("ambiguous BIOS APOB entry".into());
    }
    if !reset.reset() || !reset.copy() {
        return Err("reset image must have reset and copy flags".into());
    }
    let reset_range = boot
        .range(reset)
        .map_err(|e| format!("reset image: {e:?}"))?;
    for directory in levels.iter() {
        for entry in directory
            .entries
            .iter()
            .filter(|e| e.kind == bios::RESET_IMAGE)
        {
            let range = directory
                .range(entry)
                .map_err(|e| format!("reset image: {e:?}"))?;
            if range != reset_range || !entry.loads_as(reset) {
                return Err("the BIOS directory levels disagree on the reset image".into());
            }
        }
    }
    flash
        .validate_prefix(bios, kept as usize, Some(reset_range.clone()))
        .map_err(|e| format!("firmware dependency would not survive composition: {e:?}"))?;
    let reset_offset =
        u32::try_from(reset_range.start).map_err(|_| "reset image source out of range")?;
    Ok(BiosDirectoryFacts {
        efs,
        reset_offset,
        reset_size: reset.size.get(),
        reset_destination: reset.destination.get(),
        apob_destination: apob.destination.get(),
    })
}

impl AmdAssembly {
    /// How the SoC's boot ROM reads the image: as its BIOS directory's
    /// place has it and, for a packed image, with the SoC's EFS generation
    /// bits.
    fn profile(&self) -> Profile {
        let mut profile = Profile::for_source(self.bios_directory);
        let Firmware::Packed { files, .. } = &self.firmware else {
            return profile;
        };
        if let Some(mask) = files.generation_mask {
            profile.generation_mask = mask;
        } else if files.generation_word.is_some() {
            // The composer verifies the specified word, not an inferred ROM mask.
            profile.generation_mask = 0;
        }
        profile
    }

    /// The EFS generation word of a packed image.
    pub(super) fn generation_word(&self) -> Result<Option<u32>, String> {
        Ok(match &self.firmware {
            Firmware::Packed { files, .. } => Some(files.generation_word_for(self.packed_slot()?)),
            Firmware::Vendor { .. } => None,
        })
    }

    /// The largest flash: 16 MiB, the window the boot ROM maps, unless the
    /// image is a packed two-level partition that addresses its files by
    /// flash offset, or a vendor image's; those boot ROMs read flash parts
    /// up to 64 MiB.
    fn max_flash_size(&self) -> u32 {
        match &self.firmware {
            Firmware::Vendor { .. } => 0x400_0000,
            Firmware::Packed { files, .. }
                if files.two_level
                    && self.packed_slot().is_ok_and(|slot| {
                        matches!(
                            levels::Addressing::of(slot),
                            levels::Addressing::Offsets { .. }
                        )
                    }) =>
            {
                0x400_0000
            }
            _ => 0x100_0000,
        }
    }

    /// The EFS field a packed partition's BIOS directory goes to.
    fn packed_slot(&self) -> Result<BiosDirectorySlot, String> {
        match self.bios_directory {
            BiosSource::Efs(slot) => Ok(slot),
            BiosSource::ImageSlots(_) => {
                Err("no packer writes image slots: keep a vendor image's".into())
            }
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        let end = |offset: u32, size: u32| offset.checked_add(size).ok_or("layout overflows");
        if self.stage_unit.is_empty()
            || self.reset_size == 0
            || self.reset_size > self.flash_size
            || self.reset_destination == 0
            || self.apob_destination == 0
            || self
                .reset_destination
                .checked_add(u64::from(self.reset_size))
                .is_none_or(|end| end > 0x1_0000_0000 || end & 0xffff != 0)
            || !(0x40000..=self.max_flash_size()).contains(&self.flash_size)
            || !self.flash_size.is_power_of_two()
        {
            return Err("the reset image must end on a 64-KiB DRAM boundary below 4 GiB".into());
        }
        if let Some(window) = &self.ffs
            && (window.size == 0 || end(window.offset, window.size)? > self.flash_size)
        {
            return Err("FFS window outside AMD flash".into());
        }
        if (self.slots).is_some_and(|slots| !anchored(&slots.to_slot_layout())) {
            return Err("the slots do not follow their two state sectors".into());
        }
        match (&self.firmware, &self.ffs) {
            (
                Firmware::Vendor {
                    image,
                    reset_offset,
                },
                ffs,
            ) => {
                // Where the vendor's firmware is the composer finds out.
                let reset_end = end(*reset_offset, self.reset_size)?;
                if let Some(store) = &self.nvram {
                    let store_end = end(store.offset, store.size)?;
                    if store.size == 0
                        || !store.offset.is_multiple_of(0x1000)
                        || !store.size.is_multiple_of(0x1000)
                        || store_end > self.flash_size
                        || (store.offset < reset_end && store_end > *reset_offset)
                        || ffs.as_ref().is_some_and(|ffs| {
                            store.offset < ffs.offset + ffs.size && store_end > ffs.offset
                        })
                    {
                        return Err(
                            "vendor AMD settings store overlaps flash content or is misaligned"
                                .into(),
                        );
                    }
                }
                if image.is_empty()
                    || image.contains('\0')
                    || reset_end > self.flash_size
                    || self.psp.compress_reset
                    || self.shared_memory.is_some()
                    || ffs.as_ref().is_some_and(|ffs| {
                        ffs.offset < reset_end && ffs.offset + ffs.size > *reset_offset
                    })
                {
                    return Err("invalid vendor AMD image: its reset image and FFS windows \
                                overlap or leave the flash, or it has a setting only packed \
                                images have"
                        .into());
                }
            }
            (
                Firmware::Packed {
                    files,
                    reset_offset,
                },
                ffs,
            ) => {
                self.packed_slot()?;
                // A native image: the reset image and the FFS each in their
                // own window outside the partition.
                let partition = files.efs_offset..files.partition_end;
                let outside = |offset: u32, size: u32| {
                    end(offset, size).map(|e| {
                        e <= self.flash_size && (e <= partition.start || offset >= partition.end)
                    })
                };
                if let Some(store) = &self.nvram {
                    let store_end = end(store.offset, store.size)?;
                    if store.offset < partition.end
                        || store.size == 0
                        || !store.offset.is_multiple_of(0x1000)
                        || !store.size.is_multiple_of(0x1000)
                        || reset_offset.is_none_or(|reset| store_end > reset)
                        || ffs
                            .as_ref()
                            .is_some_and(|ffs| ffs.offset + ffs.size > store.offset)
                    {
                        return Err(
                            "AMD settings store overlaps flash content or is misaligned".into()
                        );
                    }
                }
                match (reset_offset, ffs) {
                    (Some(reset), ffs) => {
                        let reset_end = end(*reset, self.reset_size)?;
                        if !outside(*reset, self.reset_size)?
                            || ffs.as_ref().is_some_and(|ffs| {
                                !outside(ffs.offset, ffs.size).unwrap_or(false)
                                    || (ffs.offset < reset_end && ffs.offset + ffs.size > *reset)
                            })
                        {
                            return Err("native AMD flash windows overlap".into());
                        }
                    }
                    (None, Some(_)) => {
                        return Err("an FFS needs a native image's reset window".into());
                    }
                    (None, None) if self.psp.compress_reset => {
                        return Err("only a native image's reset image is compressed".into());
                    }
                    (None, None) => {}
                }
                let state = |slots: crate::x86_flash::X86SlotLayout| {
                    slots.to_slot_layout().state_sectors().0
                };
                if self.slots.is_some_and(|slots| state(slots) < partition.end) {
                    return Err("the slots' state overlaps the PSP partition".into());
                }
                if files.flash_size != self.flash_size
                    || files.efs_offset >= files.partition_end
                    || files.partition_end > files.flash_size
                    || files
                        .generation_word
                        .is_some_and(|word| word & self.profile().generation_mask != 0)
                    || files.psp.len() > 64
                    || files.bios.len() > 64
                {
                    return Err("invalid AMD PSP image geometry or budget".into());
                }
                if files.two_level {
                    // The packer checks the entries.
                    if reset_offset.is_none() || files.apcb.is_some() || files.psp_app {
                        return Err(
                            "a two-level partition is a native image with board APCB files".into(),
                        );
                    }
                    // Picasso's settings; two-level partitions list these
                    // as entries.
                    if files.micron
                        || files.soft_fuse.is_some()
                        || files.apob_nv.is_some()
                        || files.psp_nv.is_some()
                    {
                        return Err("a two-level partition has its NV areas and soft fuse as \
                                    entries, and no Micron setting"
                            .into());
                    }
                } else {
                    if files.generation_mask.is_some()
                        || files.generation_word.is_some()
                        || files.espi.is_some()
                        || files.spi_read_mode.is_none_or(|mode| mode > 7)
                        || files.spi_speed.is_none_or(|speed| speed > 3)
                        || files.soft_fuse.is_none()
                        || !files.fixed.is_empty()
                    {
                        return Err("invalid single-level PSP image settings".into());
                    }
                    for (bios, blobs) in [(false, &files.psp), (true, &files.bios)] {
                        for file in blobs {
                            super::validate_key(file.key, bios)?;
                        }
                    }
                }
                let mut keys = std::collections::BTreeSet::new();
                for (bios, blobs) in [(false, &files.psp), (true, &files.bios)] {
                    for file in blobs {
                        if file.path.is_empty()
                            || file.path.contains('\0')
                            || !keys.insert((bios, file.key, file.level))
                        {
                            return Err("invalid or duplicate AMD file declaration".into());
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// The image inputs: the PSP and BIOS blobs in their order. Their namespaces are image-only,
    /// never a compiler environment.
    pub fn bindings(&self) -> Result<Vec<FileBinding>, String> {
        self.validate()?;
        Ok(match &self.firmware {
            Firmware::Vendor { image, .. } => vec![FileBinding {
                environment: "VENDOR_IMAGE".into(),
                path: image.clone(),
                capacity: u64::from(self.flash_size),
            }],
            Firmware::Packed { files, .. } => {
                let capacity = u64::from(files.partition_end - files.efs_offset);
                let blobs = [("PSP", &files.psp), ("BIOS", &files.bios)]
                    .into_iter()
                    .flat_map(|(namespace, blobs)| {
                        blobs.iter().map(move |file| FileBinding {
                            // A key can be in each level with its own file.
                            environment: format!(
                                "{namespace}_{:02X}_{:02X}_{:02X}{}",
                                file.key.kind,
                                file.key.subprogram,
                                file.key.instance,
                                match file.level {
                                    Level::Both => "",
                                    Level::One => "_L1",
                                    Level::Two => "_L2",
                                }
                            ),
                            path: file.path.clone(),
                            capacity,
                        })
                    });
                // The APCB template, then each instance's SPD.
                let apcb = files.apcb.iter().flat_map(|apcb| {
                    core::iter::once(("APCB_TEMPLATE".to_string(), &apcb.template)).chain(
                        apcb.spds
                            .iter()
                            .enumerate()
                            .map(|(i, spd)| (format!("APCB_SPD_{i:02X}"), spd)),
                    )
                });
                let apcb = apcb.map(|(environment, path)| FileBinding {
                    environment,
                    path: path.clone(),
                    capacity: 0x1_0000,
                });
                blobs.chain(apcb).collect()
            }
        })
    }

    fn check_facts(&self, facts: &BiosDirectoryFacts, reset_offset: u32) -> Result<(), String> {
        let found = (
            facts.reset_offset,
            facts.reset_size,
            facts.reset_destination,
            facts.apob_destination,
        );
        let planned = (
            reset_offset,
            self.reset_size,
            self.reset_destination,
            self.apob_destination,
        );
        if found != planned {
            return Err(format!(
                "the BIOS directory {facts:?} doesn't match the reset image at {reset_offset:#x}, \
                 {:#x} bytes to {:#x}, and the APOB at {:#x}",
                self.reset_size, self.reset_destination, self.apob_destination
            ));
        }
        Ok(())
    }

    /// Compose the image. `sources` follows [`Self::bindings`]; `reset` is
    /// the stage's flat binary of exactly `reset_size` bytes; `ffs` the
    /// assembled FFS if the image has one, whose locator and verification
    /// policy go into the stage's placeholders.
    pub fn assemble(
        &self,
        sources: &[&[u8]],
        reset: &[u8],
        ffs: Option<&[u8]>,
    ) -> Result<AmdImage, String> {
        self.assemble_seeded(sources, reset, ffs, None)
    }

    /// Compose an image, optionally filling its reserved EFI settings store.
    pub fn assemble_seeded(
        &self,
        sources: &[&[u8]],
        reset: &[u8],
        ffs: Option<&[u8]>,
        seed: Option<&crate::options::Seed>,
    ) -> Result<AmdImage, String> {
        self.validate()?;
        if let Some(seed) = seed
            && self.nvram.map(|s| (s.offset, s.size as usize))
                != Some((seed.offset, seed.bytes.len()))
        {
            return Err("settings: the seed does not match the AMD flash plan's store".into());
        }
        if reset.len() != self.reset_size as usize {
            return Err(format!(
                "reset image is {:#x} bytes, the BIOS directory entry {:#x}",
                reset.len(),
                self.reset_size
            ));
        }
        let vector = &reset[reset.len().saturating_sub(16)..];
        if vector.iter().all(|&b| b == 0) || vector.iter().all(|&b| b == 0xff) {
            return Err("the reset image has no reset vector in its last 16 bytes".into());
        }
        if sources.len() != self.bindings()?.len() {
            return Err("AMD image source count mismatch".into());
        }
        let mut stage = match (&self.ffs, ffs) {
            (Some(window), Some(ffs)) if ffs.len() <= window.size as usize => {
                patch_stage(reset, ffs)?
            }
            (Some(window), Some(ffs)) => {
                return Err(format!(
                    "FFS ({:#x} bytes) exceeds its flash window ({:#x})",
                    ffs.len(),
                    window.size
                ));
            }
            (None, None) => reset.to_vec(),
            _ => return Err("the FFS doesn't match the image's".into()),
        };
        let slots = self.slots.map(|slots| slots.to_slot_layout());
        if let (Some(slots), Some(window), Some(ffs)) = (&slots, &self.ffs, ffs) {
            let slot = slots.extent(Slot::A).ok_or("no slot A")?;
            if ffs.len() > slot.size as usize {
                return Err(format!(
                    "FFS ({:#x} bytes) exceeds a slot ({:#x})",
                    ffs.len(),
                    slot.size
                ));
            }
            let count = if slots.is_ab() { 2 } else { 1 };
            let anchor = FlashAnchor::new(self.flash_size, window.offset, ffs.len() as u32)
                .with_slots(count, slots.state_sectors().0, slot.size);
            let site = find_unique(&stage, FlashAnchor::placeholder().as_bytes(), 8)
                .ok_or("slots need a stage with a flash anchor")?;
            stage[site..site + ANCHOR_SIZE].copy_from_slice(anchor.as_bytes());
        }
        // The EFS, the BIOS directory and the reset image's flash offset
        // the PSP must find.
        let (offset, bytes, kept, efs, reset_offset) = match &self.firmware {
            Firmware::Vendor { reset_offset, .. } => {
                let donor = sources[0];
                if donor.len() != self.flash_size as usize {
                    return Err(format!(
                        "the vendor image is {:#x} bytes, not the {:#x} of the flash",
                        donor.len(),
                        self.flash_size
                    ));
                }
                let composed = vendor::compose(
                    donor,
                    self.profile(),
                    self.bios_directory,
                    &vendor::Placement {
                        stage: &stage,
                        reset_offset: *reset_offset,
                        reset_destination: self.reset_destination,
                        apob_destination: self.apob_destination,
                        ffs: self
                            .ffs
                            .as_ref()
                            .zip(ffs)
                            .map(|(window, ffs)| vendor::Window {
                                region: FlashRegion {
                                    offset: window.offset,
                                    size: window.size,
                                },
                                content: Some(ffs),
                            }),
                        nvram: self.nvram.map(|region| vendor::Window {
                            region,
                            content: seed.map(|seed| seed.bytes.as_slice()),
                        }),
                    },
                )?;
                let (efs, _) = Flash::new(&composed.image)
                    .with_profile(self.profile())
                    .efs_checked()
                    .map_err(|e| format!("EFS: {e:?}"))?;
                (
                    0,
                    composed.image,
                    self.flash_size,
                    efs,
                    Some(composed.reset_offset),
                )
            }
            Firmware::Packed {
                files,
                reset_offset: None,
                ..
            } => {
                let packed = self.pack(files, sources, stage.clone(), None)?;
                let efs = files.efs_offset as usize;
                (packed.offset, packed.bytes, files.flash_size, efs, None)
            }
            Firmware::Packed {
                files,
                reset_offset: Some(reset_offset),
                ..
            } => {
                let packed = self.pack(files, sources, stage.clone(), Some(*reset_offset))?;
                let mut image = vec![0xff; self.flash_size as usize];
                image[packed.offset as usize..][..packed.bytes.len()]
                    .copy_from_slice(&packed.bytes);
                let reset = if self.psp.compress_reset {
                    let reset = amd_compress(&stage);
                    if reset.len() > stage.len() {
                        return Err("the compressed reset image is larger than the stage".into());
                    }
                    reset
                } else {
                    stage.clone()
                };
                image[*reset_offset as usize..][..reset.len()].copy_from_slice(&reset);
                if let (Some(window), Some(ffs)) = (&self.ffs, ffs) {
                    // A new image has the same release everywhere and no
                    // slot state.
                    let copies = [Slot::A, Slot::B]
                        .into_iter()
                        .filter_map(|slot| slots.as_ref()?.extent(slot))
                        .map(|extent| extent.offset);
                    for offset in copies.chain([window.offset]) {
                        image[offset as usize..][..ffs.len()].copy_from_slice(ffs);
                    }
                }
                if let Some(seed) = seed {
                    image[seed.offset as usize..][..seed.bytes.len()].copy_from_slice(&seed.bytes);
                }
                let efs = files.efs_offset as usize;
                // Nothing else may look like an EFS where a boot ROM searches.
                if let Some(stray) = PROBES.map(|probe| probe as usize).into_iter().find(|&at| {
                    at != efs && image.get(at..at + 4) == Some(&SIGNATURE.to_le_bytes())
                }) {
                    return Err(format!("a second EFS signature at {stray:#x}"));
                }
                (0, image, self.flash_size, efs, Some(*reset_offset))
            }
        };
        // Read it back as the PSP does: from the kept firmware, not through
        // an EFS in fstart's bytes.
        let mut flash = vec![0xff; self.flash_size as usize];
        flash[offset as usize..offset as usize + bytes.len()].copy_from_slice(&bytes);
        let facts = read_bios_directory_as(&flash, kept, self.profile(), self.bios_directory)?;
        self.check_facts(&facts, reset_offset.unwrap_or(facts.reset_offset))?;
        let start = facts.reset_offset as usize;
        let region = flash.get(start..start + stage.len()).unwrap_or_default();
        let found = if self.psp.compress_reset {
            amd_decompress(region, stage.len())
        } else {
            Some(region.to_vec())
        };
        if facts.efs != efs || found.as_deref() != Some(&stage[..]) {
            return Err("the PSP wouldn't find the stage in the composed image".into());
        }
        Ok(AmdImage {
            offset,
            bytes,
            facts,
        })
    }

    /// Pack the PSP partition from `sources` in [`Self::bindings`] order.
    /// This does not authenticate the blobs.
    fn pack(
        &self,
        files: &PspFiles,
        sources: &[&[u8]],
        reset: Vec<u8>,
        reset_offset: Option<u32>,
    ) -> Result<super::PackedImage, String> {
        if files.two_level {
            return self.pack_two_level(files, sources, reset.len(), reset_offset);
        }
        let blobs = |declared: &[FileBlob], bytes: &[&[u8]]| {
            declared
                .iter()
                .zip(bytes)
                .map(|(file, bytes)| Blob {
                    key: file.key,
                    bytes: bytes.to_vec(),
                })
                .collect()
        };
        let split = files.psp.len();
        let apcb_at = split + files.bios.len();
        let mut psp: Vec<Blob> = blobs(&files.psp, &sources[..split]);
        if files.psp_app {
            psp.push(Blob {
                key: Key::new(super::psp_app::PSP_ENTRY, 0, 0),
                bytes: super::psp_app::image(),
            });
        }
        // The microcode goes into the FFS, not the BIOS directory.
        let mut bios: Vec<Blob> = blobs(&files.bios, &sources[split..apcb_at]);
        bios.retain(|blob: &Blob| blob.key.kind != bios::MICROCODE);
        if let Some(apcb) = &files.apcb {
            let template = sources[apcb_at];
            for (instance, spd) in sources[apcb_at + 1..].iter().enumerate() {
                let instance = u8::try_from(instance).map_err(|_| "too many APCB instances")?;
                let bytes = apcb.instance(template, spd)?;
                // Each instance has its own backup copy, as the board
                // vendor's image has.
                bios.push(Blob {
                    key: Key::new(bios::APCB_BACKUP, 0, instance),
                    bytes: bytes.clone(),
                });
                bios.push(Blob {
                    key: Key::new(bios::APCB, 0, instance),
                    bytes,
                });
            }
        }
        if !files.apcb_overlay.is_empty() {
            let mut apcbs: Vec<(Key, &mut Vec<u8>)> = bios
                .iter_mut()
                .filter(|b| super::apcb::is_apcb(b.key))
                .map(|b| (b.key, &mut b.bytes))
                .collect();
            super::apcb::apply(&mut apcbs, &files.apcb_overlay)?;
        }
        SingleLevelImage {
            bios_directory: self.packed_slot()?,
            flash_size: files.flash_size,
            efs_offset: files.efs_offset,
            partition_end: files.partition_end,
            spi_read_mode: files.spi_read_mode.ok_or("no SPI read mode")?,
            spi_speed: files.spi_speed.ok_or("no SPI speed")?,
            micron: files.micron,
            soft_fuse: files.soft_fuse.ok_or("no soft fuse")?,
            psp,
            bios,
            reset_image: reset,
            reset_slot: reset_offset.map(|offset| (offset, self.psp.compress_reset)),
            reset_destination: self.reset_destination,
            apob_destination: self.apob_destination,
            shared_memory: self.shared_memory,
            apob_nv: files.apob_nv,
            psp_nv: files.psp_nv,
        }
        .pack()
    }

    /// The two-level partition of `files`, with the reset image of
    /// `reset_size` bytes at `reset_offset`.
    fn pack_two_level(
        &self,
        files: &PspFiles,
        sources: &[&[u8]],
        reset_size: usize,
        reset_offset: Option<u32>,
    ) -> Result<super::PackedImage, String> {
        let reset = levels::Reset {
            offset: reset_offset.ok_or("a two-level partition needs a reset window")?,
            size: u32::try_from(reset_size).map_err(|_| "reset image too large")?,
            destination: self.reset_destination,
            compressed: self.psp.compress_reset,
        };
        let mut sources = sources.iter();
        files
            .two_level(
                self.packed_slot()?,
                |_| Ok(sources.next().ok_or("missing AMD file")?.to_vec()),
                reset,
                self.apob_destination,
            )?
            .pack()
    }
}

impl PspFiles {
    /// The microcode patches the FFS carries for the CPU driver: those of
    /// the SoC's blob table, or else the BIOS directory's `0x66` entries.
    pub fn cpu_microcode(&self) -> impl Iterator<Item = &String> {
        let entries = (self.bios.iter())
            .filter(|f| self.microcode.is_empty() && f.key.kind == bios::MICROCODE)
            .map(|f| &f.path);
        self.microcode.iter().chain(entries)
    }

    /// The EFS generation word the boot ROM of `slot` takes the image by.
    fn generation_word_for(&self, slot: BiosDirectorySlot) -> u32 {
        let mask = (self.generation_mask).unwrap_or(Profile::for_slot(slot).generation_mask);
        self.generation_word.unwrap_or(!mask)
    }

    /// The two-level partition of these files for the PSP of `slot`, each
    /// file's bytes from `read` in [`AmdAssembly::bindings`] order. BIOS
    /// entries listed here are distinct from any patch files in the FFS.
    pub fn two_level(
        &self,
        slot: fstart_amdfw_format::efs::BiosDirectorySlot,
        mut read: impl FnMut(&FileBlob) -> Result<Vec<u8>, String>,
        reset: levels::Reset,
        apob_destination: u64,
    ) -> Result<TwoLevelImage, String> {
        if !self.two_level || self.apcb.is_some() || self.psp_app {
            return Err("not a two-level partition of files".into());
        }
        let mut entries = |declared: &[FileBlob]| -> Result<Vec<_>, String> {
            declared
                .iter()
                .map(|file| {
                    Ok(levels::Entry {
                        key: file.key,
                        level: file.level,
                        content: levels::Content::File(read(file)?),
                    })
                })
                .collect()
        };
        let mut psp = entries(&self.psp)?;
        let mut bios = entries(&self.bios)?;
        if !self.apcb_overlay.is_empty() {
            let mut apcbs: Vec<(Key, &mut Vec<u8>)> = bios
                .iter_mut()
                .filter_map(|entry| {
                    if !super::apcb::is_apcb(entry.key) {
                        return None;
                    }
                    match &mut entry.content {
                        levels::Content::File(bytes) => Some((entry.key, bytes)),
                        _ => None,
                    }
                })
                .collect();
            super::apcb::apply(&mut apcbs, &self.apcb_overlay)?;
        }
        for fixed in &self.fixed {
            let entry = levels::Entry {
                key: fixed.key,
                level: fixed.level,
                content: match fixed.content {
                    Fixed::Erased(size) => levels::Content::Erased(size),
                    Fixed::Value(value) => levels::Content::Value(value),
                },
            };
            if fixed.psp { &mut psp } else { &mut bios }.push(entry);
        }
        Ok(TwoLevelImage {
            slot,
            generation_word: self.generation_word_for(slot),
            // The boot ROM maps the first 16 MiB of a larger part; flash
            // offsets address it from the part's start.
            flash_size: self.flash_size.min(0x100_0000),
            efs_offset: self.efs_offset,
            partition_end: self.partition_end,
            spi: self.spi_read_mode.zip(self.spi_speed),
            espi: self.espi,
            psp,
            bios,
            reset,
            apob_destination,
        })
    }
}

/// The stage with the FFS's locator and verification policy in the places
/// of its placeholders.
fn patch_stage(reset: &[u8], ffs: &[u8]) -> Result<Vec<u8>, String> {
    use fstart_core::ffs::{
        LOCATOR_SIZE, LocatorBlock,
        trust::{TRUST_SIZE, TrustBlock},
    };
    let mut stage = reset.to_vec();
    let anchor = fstart_ffs::FfsReader::new(ffs)
        .scan_for_anchor()
        .map_err(|e| format!("FFS anchor not found: {e:?}"))?;
    let mut placeholder = [0; LOCATOR_SIZE];
    LocatorBlock::placeholder().write_to(&mut placeholder);
    let site = find_unique(&stage, &placeholder, 1).ok_or("no unique anchor site in the stage")?;
    stage[site..site + LOCATOR_SIZE].copy_from_slice(&ffs[anchor..anchor + LOCATOR_SIZE]);

    let mut trust_placeholder = [0; TRUST_SIZE];
    TrustBlock::placeholder().write_to(&mut trust_placeholder);
    let trust = (0..ffs.len().saturating_sub(TRUST_SIZE - 1))
        .step_by(8)
        .filter(|&o| ffs[o..o + TRUST_SIZE] != trust_placeholder)
        .find_map(|o| TrustBlock::parse(&ffs[o..o + TRUST_SIZE]).filter(|b| b.key_count > 0))
        .ok_or("no finalized trust block in the FFS")?;
    let site =
        find_unique(&stage, &trust_placeholder, 8).ok_or("no unique trust site in the stage")?;
    trust.write_to(&mut stage[site..site + TRUST_SIZE]);
    Ok(stage)
}

fn find_unique(haystack: &[u8], needle: &[u8], step: usize) -> Option<usize> {
    let mut sites = (0..haystack.len().saturating_sub(needle.len() - 1))
        .step_by(step)
        .filter(|&o| &haystack[o..o + needle.len()] == needle);
    let first = sites.next()?;
    sites.next().is_none().then_some(first)
}
