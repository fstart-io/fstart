// SPDX-License-Identifier: MIT OR Apache-2.0
//! A flash image with a vendor image's PSP firmware kept byte for byte:
//! every extent the PSP and the firmware it loads read
//! ([`Flash::visit`]): the EFS, every directory, image slot header and
//! file, the NV stores the PSP and ABL write among them. That is the
//! vendor's; the rest of the flash is erased, then holds the stage and the
//! FFS. Only the BIOS directories change: every `0x62` names the stage at
//! its flash offset (flash-relative, uncompressed), every `0x61` the
//! APOB's DRAM destination, their checksums recomputed. ISH, PSP
//! directories and the signed blobs are untouched. The entries of a BIOS
//! directory that isn't table-relative have no address mode of their own:
//! those of AM4 images stay the vendor's, and the stage takes the slot of
//! the vendor's reset image.
//!
//! Phoenix images are made this way: no packer writes its image slot
//! headers, and the PSP firmware a machine came with is the one to keep.
use super::FlashRegion;
use core::ops::Range;
use fstart_amdfw_format::{
    BiosSource, Error as DirError, Extent, Flash, Profile,
    directory::{Address, AddressMode, BiosEntry, BiosFlags, Directory, bios, modify_entries},
    efs,
};

/// A flash window the image reserves outside the vendor's firmware, and
/// the bytes it starts with; the rest of it stays erased.
#[derive(Debug, Clone, Copy)]
pub struct Window<'a> {
    pub region: FlashRegion,
    pub content: Option<&'a [u8]>,
}

/// What the image places outside the vendor's firmware.
#[derive(Debug, Clone, Copy)]
pub struct Placement<'a> {
    /// The stage, the reset image.
    pub stage: &'a [u8],
    /// Its flash offset, if the vendor's firmware leaves that free; else
    /// it goes to the highest free erase block boundary that fits it.
    pub reset_offset: u32,
    /// Where the PSP copies the stage.
    pub reset_destination: u64,
    /// Where the PSP writes the APOB.
    pub apob_destination: u64,
    /// The FFS in its window.
    pub ffs: Option<Window<'a>>,
    /// The settings store, starting with its seed if it has one.
    pub nvram: Option<Window<'a>>,
}

/// A composed image and where its stage went.
#[derive(Debug)]
pub struct Composed {
    pub image: Vec<u8>,
    pub reset_offset: u32,
}

/// The flash's erase block: a stage the composer places starts on one.
const ERASE_BLOCK: usize = 0x1000;

/// What the PSP reads of an image.
#[derive(Debug, PartialEq, Eq)]
struct Firmware {
    /// The extents the PSP reads but the reset images, sorted and merged.
    kept: Vec<Range<usize>>,
    /// The offsets of the BIOS directories.
    bios: Vec<usize>,
    /// The reset images' extents.
    resets: Vec<Range<usize>>,
}

/// `ranges` sorted, those that overlap or touch as one.
fn merged(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

fn firmware(image: &[u8], profile: Profile, bios: BiosSource) -> Result<Firmware, String> {
    let flash = Flash::new(image).with_profile(profile);
    let mut kept: Vec<Range<usize>> = Vec::new();
    let mut directories = Vec::new();
    let mut resets = Vec::new();
    flash
        .visit(bios, |range, extent| {
            match extent {
                // No length: it can't be kept.
                Extent::Ancillary {
                    pointer,
                    bounded: false,
                } => return Err(DirError::AncillaryPointer(pointer)),
                Extent::BiosFile(bios::RESET_IMAGE) => {
                    resets.push(range);
                    return Ok(());
                }
                Extent::BiosDirectory => directories.push(range.start),
                _ => {}
            }
            kept.push(range);
            Ok(())
        })
        .map_err(|e| format!("vendor PSP firmware: {e:?}"))?;
    directories.sort_unstable();
    directories.dedup();
    resets.sort_by_key(|range| range.start);
    resets.dedup();
    Ok(Firmware {
        kept: merged(kept),
        bios: directories,
        resets,
    })
}

/// The BIOS directory at `offset`, a `$BHD` or a `$BL2`.
fn bios_directory(flash: Flash<'_>, offset: usize) -> Result<Directory<'_, BiosEntry>, String> {
    Directory::read_either(flash, offset)
        .map(|(_, directory)| directory)
        .map_err(|e| format!("BIOS directory {offset:#x}: {e:?}"))
}

/// `window`, the `name`, overlaps none of `occupied`.
fn clear_of(occupied: &[Range<usize>], window: &Range<usize>, name: &str) -> Result<(), String> {
    match occupied
        .iter()
        .find(|r| r.start < window.end && window.start < r.end)
    {
        Some(r) => Err(format!(
            "the {name} at {:#x}..{:#x} overlaps flash content at {:#x}..{:#x}",
            window.start, window.end, r.start, r.end
        )),
        None => Ok(()),
    }
}

fn window(offset: u32, size: usize, flash: usize, name: &str) -> Result<Range<usize>, String> {
    let start = offset as usize;
    start
        .checked_add(size)
        .filter(|&end| size != 0 && end <= flash)
        .map(|end| start..end)
        .ok_or_else(|| format!("the {name} is empty or outside the flash"))
}

/// The window `reserved` names, the `name`, in a flash of `flash` bytes
/// with `occupied` taken, and what it starts with.
fn reserve<'a>(
    reserved: &Window<'a>,
    flash: usize,
    occupied: &[Range<usize>],
    name: &str,
) -> Result<(Range<usize>, &'a [u8]), String> {
    let range = window(
        reserved.region.offset,
        reserved.region.size as usize,
        flash,
        name,
    )?;
    clear_of(occupied, &range, name)?;
    let content = reserved.content.unwrap_or_default();
    if content.len() > range.len() {
        return Err(format!("the {name}'s content exceeds its window"));
    }
    Ok((range, content))
}

/// Where the stage of `size` bytes goes in a flash of `flash` bytes with
/// `occupied` (sorted, merged) taken: at `preferred` if that is free, else
/// at the highest erase block boundary with room for it.
fn place_stage(
    occupied: &[Range<usize>],
    preferred: u32,
    size: usize,
    flash: usize,
) -> Result<Range<usize>, String> {
    if let Ok(preferred) = window(preferred, size, flash, "stage")
        && clear_of(occupied, &preferred, "stage").is_ok()
    {
        return Ok(preferred);
    }
    // The gaps the occupied ranges leave, from the top of the flash down.
    let ceilings = core::iter::once(flash).chain(occupied.iter().rev().map(|r| r.start));
    let floors = occupied.iter().rev().map(|r| r.end).chain([0]);
    ceilings
        .zip(floors)
        .find_map(|(ceiling, floor)| {
            let start = ceiling.checked_sub(size)?;
            let start = start - start % ERASE_BLOCK;
            (size != 0 && start >= floor).then_some(start..start + size)
        })
        .ok_or_else(|| format!("no free flash range of {size:#x} bytes for the stage"))
}

/// The image of `donor`'s PSP firmware (as the boot ROM of `profile` reads
/// it, its PSP finding the BIOS directory as `bios` says) with `place`'s
/// stage, FFS and settings store. Read back before it is returned.
pub fn compose(
    donor: &[u8],
    profile: Profile,
    bios: BiosSource,
    place: &Placement<'_>,
) -> Result<Composed, String> {
    let vendor = firmware(donor, profile, bios)?;
    let ffs = place
        .ffs
        .map(|ffs| reserve(&ffs, donor.len(), &vendor.kept, "FFS"))
        .transpose()?;
    let nvram = place
        .nvram
        .map(|store| {
            let (range, seed) = reserve(&store, donor.len(), &vendor.kept, "settings store")?;
            if let Some((ffs, _)) = &ffs {
                clear_of(core::slice::from_ref(ffs), &range, "settings store")?;
            }
            if store.content.is_some() && seed.len() != range.len() {
                return Err("the settings store's seed is not as large as the store".to_string());
            }
            Ok((range, seed))
        })
        .transpose()?;
    let occupied = merged(
        vendor
            .kept
            .iter()
            .chain(ffs.iter().chain(&nvram).map(|(range, _)| range))
            .cloned()
            .collect(),
    );
    let reset = place_stage(
        &occupied,
        place.reset_offset,
        place.stage.len(),
        donor.len(),
    )?;
    let reset_offset = u32::try_from(reset.start).map_err(|_| "stage offset exceeds 32 bits")?;
    let stage_size = u32::try_from(place.stage.len()).map_err(|_| "stage too large")?;

    let mut image = vec![0xff; donor.len()];
    for range in &vendor.kept {
        image[range.clone()].copy_from_slice(&donor[range.clone()]);
    }
    let theirs = Flash::new(donor).with_profile(profile);
    for &offset in &vendor.bios {
        // Only the entries of a table-relative directory have a mode of
        // their own, which naming the stage by its flash offset takes. The
        // entries of any other directory stay as they are, so the stage has
        // to take the vendor's slot.
        let directory = bios_directory(theirs, offset)?;
        let mode = directory.header.address_mode();
        if mode != AddressMode::Table {
            let unchanged = directory.entries.iter().all(|e| match e.kind {
                bios::RESET_IMAGE => {
                    e.destination() == place.reset_destination
                        && !e.compressed()
                        && vendor.resets == [reset.clone()]
                }
                bios::APOB => e.destination() == place.apob_destination,
                _ => true,
            });
            if !unchanged {
                return Err(format!(
                    "BIOS directory {offset:#x} is not table-relative ({mode:?}): the stage has \
                     to be where the vendor's reset image is, in flash and in DRAM"
                ));
            }
            continue;
        }
        modify_entries(&mut image, offset, |e: &mut BiosEntry| match e.kind {
            bios::RESET_IMAGE => {
                e.modify_source(Address::MODE::Flash + Address::LOCATION.val(reset_offset.into()));
                e.size.set(stage_size);
                e.destination.set(place.reset_destination);
                e.modify_flags(
                    BiosFlags::COMPRESSED::CLEAR + BiosFlags::RESET::SET + BiosFlags::COPY::SET,
                );
            }
            bios::APOB => e.destination.set(place.apob_destination),
            _ => {}
        })
        .ok_or_else(|| format!("BIOS directory {offset:#x} moved"))?;
    }
    image[reset.clone()].copy_from_slice(place.stage);
    for (range, content) in ffs.iter().chain(&nvram) {
        image[range.start..][..content.len()].copy_from_slice(content);
    }
    verify(donor, &image, profile, bios, &vendor, &reset, place)?;
    Ok(Composed {
        image,
        reset_offset,
    })
}

/// Read `image` back as the PSP does: the same firmware as `donor`'s, its
/// bytes the vendor's but the BIOS directories' `0x61` and `0x62` entries,
/// which name the APOB destination and the stage, and no other EFS where
/// the boot ROM looks for one.
fn verify(
    donor: &[u8],
    image: &[u8],
    profile: Profile,
    bios: BiosSource,
    vendor: &Firmware,
    reset: &Range<usize>,
    place: &Placement<'_>,
) -> Result<(), String> {
    let composed = firmware(image, profile, bios)?;
    if composed.kept != vendor.kept || composed.bios != vendor.bios {
        return Err("the composed image's PSP firmware isn't the vendor's".into());
    }
    if composed.resets.is_empty() || composed.resets.iter().any(|r| r != reset) {
        return Err("a 0x62 entry misses the stage".into());
    }
    let (theirs, ours) = (
        Flash::new(donor).with_profile(profile),
        Flash::new(image).with_profile(profile),
    );
    // The directory tables differ in their 0x61 and 0x62 entries and the
    // checksum; everything else kept is the vendor's bytes.
    let mut tables = Vec::new();
    for &offset in &vendor.bios {
        let (before, after) = (
            bios_directory(theirs, offset)?,
            bios_directory(ours, offset)?,
        );
        let handoff = |e: &BiosEntry| matches!(e.kind, bios::APOB | bios::RESET_IMAGE);
        let same = before.entries.len() == after.entries.len()
            && before.header.cookie == after.header.cookie
            && before.header.additional == after.header.additional
            && before.entries.iter().zip(after.entries).all(|(b, a)| {
                b.kind == a.kind
                    && (handoff(b)
                        || zerocopy::IntoBytes::as_bytes(b) == zerocopy::IntoBytes::as_bytes(a))
            });
        let placed = after.entries.iter().all(|e| match e.kind {
            bios::RESET_IMAGE => {
                e.destination() == place.reset_destination
                    && e.reset()
                    && e.copy()
                    && !e.compressed()
            }
            bios::APOB => e.destination() == place.apob_destination,
            _ => true,
        });
        if !same || !placed {
            return Err(format!(
                "BIOS directory {offset:#x} changed beyond its handoff"
            ));
        }
        tables.push(offset..offset + after.table().len());
    }
    for range in &vendor.kept {
        let mut at = range.start;
        while at < range.end {
            let end = tables
                .iter()
                .filter(|t| t.start >= at && t.start < range.end)
                .map(|t| t.start)
                .min()
                .unwrap_or(range.end);
            if image[at..end] != donor[at..end] {
                return Err(format!(
                    "vendor PSP firmware bytes at {at:#x}..{end:#x} changed"
                ));
            }
            at = tables
                .iter()
                .find(|t| t.start == end)
                .map_or(range.end, |t| t.end.max(end));
        }
    }
    // The boot ROM takes the first EFS of its window it finds.
    let (efs, _) = ours.efs_checked().map_err(|e| format!("EFS: {e:?}"))?;
    let window = image.len().min(efs::WINDOW as usize);
    let stray = efs::PROBES
        .iter()
        .filter_map(|&probe| (window + probe as usize).checked_sub(efs::WINDOW as usize))
        .find(|&at| at != efs && image[at..at + 4] == efs::SIGNATURE.to_le_bytes());
    match stray {
        Some(at) => Err(format!(
            "an EFS signature at {at:#x}, where the boot ROM looks for one"
        )),
        None => Ok(()),
    }
}
