// SPDX-License-Identifier: MIT OR Apache-2.0
//! A flash image with a vendor image's PSP firmware kept byte for byte:
//! every extent the PSP and the firmware it loads read
//! ([`Flash::visit`]): the EFS, every directory, image slot header and
//! file, the NV stores the PSP and ABL write among them. That is the
//! vendor's; the rest of the flash is erased, then holds the stage and the
//! FFS. Only the BIOS directories change: every `0x62` names the stage at
//! its flash offset (flash-relative, uncompressed), every `0x61` the
//! APOB's DRAM destination, their checksums recomputed. ISH, PSP
//! directories and the signed blobs are untouched.
//!
//! Phoenix images are made this way: no packer writes its image slot
//! headers, and the PSP set a unit booted with is the one to keep.
use core::ops::Range;
use fstart_amdfw_format::{
    Error as DirError, Extent, Flash, Profile,
    directory::{BIOS_COOKIE, BiosEntry, Directory, bios, modify_entries},
    efs,
};

/// What the image places outside the vendor's firmware.
#[derive(Debug, Clone, Copy)]
pub struct Placement<'a> {
    /// The stage, at this flash offset.
    pub stage: &'a [u8],
    pub reset_offset: u32,
    /// Where the PSP copies the stage.
    pub reset_destination: u64,
    /// Where the PSP writes the APOB.
    pub apob_destination: u64,
    /// The FFS, at its flash offset.
    pub ffs: Option<(u32, &'a [u8])>,
    /// Optional reserved NVRAM store `(offset, size, seed)` in the erased region.
    pub nvram: Option<(u32, u32, Option<&'a [u8]>)>,
}

/// A 64-bit directory source in the flash-relative mode (AMD #55758 mode 1).
const FLASH_RELATIVE: u64 = 1 << 62;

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

fn firmware(image: &[u8], profile: Profile) -> Result<Firmware, String> {
    let flash = Flash::new(image).with_profile(profile);
    let mut kept: Vec<Range<usize>> = Vec::new();
    let mut directories = Vec::new();
    let mut resets = Vec::new();
    flash
        .visit(profile.bios, |range, extent| {
            match extent {
                // No length: it can't be kept.
                Extent::Ancillary {
                    pointer,
                    bounded: false,
                } => return Err(DirError::AncillaryPointer(pointer)),
                Extent::File {
                    bios: true,
                    kind: bios::RESET_IMAGE,
                } => {
                    resets.push(range);
                    return Ok(());
                }
                Extent::Directory { bios: true } => directories.push(range.start),
                _ => {}
            }
            kept.push(range);
            Ok(())
        })
        .map_err(|e| format!("vendor PSP firmware: {e:?}"))?;
    kept.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in kept {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    directories.sort_unstable();
    directories.dedup();
    resets.sort_by_key(|range| range.start);
    resets.dedup();
    Ok(Firmware {
        kept: merged,
        bios: directories,
        resets,
    })
}

/// The BIOS directory at `offset`, a `$BHD` or a `$BL2`.
fn bios_directory(flash: Flash<'_>, offset: usize) -> Result<Directory<'_, BiosEntry>, String> {
    let level = usize::from(!flash.bytes()[offset..].starts_with(&BIOS_COOKIE));
    Directory::read_checked(flash, offset, level)
        .map_err(|e| format!("BIOS directory {offset:#x}: {e:?}"))
}

/// `window`, the `name`, overlaps none of `kept`.
fn clear_of(kept: &[Range<usize>], window: &Range<usize>, name: &str) -> Result<(), String> {
    match kept
        .iter()
        .find(|r| r.start < window.end && window.start < r.end)
    {
        Some(r) => Err(format!(
            "the {name} at {:#x}..{:#x} overlaps the vendor's PSP firmware at {:#x}..{:#x}",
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

/// Choose a flash offset for the reset stage (`size` bytes): `preferred` if it
/// clears the donor's kept PSP firmware and `reserved` windows (FFS/NVRAM),
/// otherwise the highest 4 KiB-aligned gap in `donor` that fits `size`.
pub fn fit_reset_offset(
    donor: &[u8],
    profile: Profile,
    preferred: u32,
    size: usize,
    reserved: &[Range<usize>],
) -> Result<u32, String> {
    let vendor = firmware(donor, profile)?;
    let mut occupied: Vec<Range<usize>> =
        vendor.kept.iter().chain(reserved.iter()).cloned().collect();
    occupied.sort_by_key(|r| r.start);
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(occupied.len());
    for range in occupied {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    if let Ok(win) = window(preferred, size, donor.len(), "stage")
        && clear_of(&merged, &win, "stage").is_ok()
    {
        return Ok(preferred);
    }
    let mut ceiling = donor.len();
    for range in merged.iter().rev() {
        if let Some(start) = ceiling.checked_sub(size).map(|s| s & !0xfff)
            && start >= range.end
        {
            return u32::try_from(start).map_err(|_| "stage offset exceeds 32 bits".into());
        }
        ceiling = ceiling.min(range.start);
    }
    if let Some(start) = ceiling.checked_sub(size).map(|s| s & !0xfff) {
        return u32::try_from(start).map_err(|_| "stage offset exceeds 32 bits".into());
    }
    Ok(preferred)
}

/// The image of `donor`'s PSP firmware (as the boot ROM of `profile` reads
/// it) with `place`'s stage and FFS. Read back before it is returned.
pub fn compose(donor: &[u8], profile: Profile, place: &Placement<'_>) -> Result<Vec<u8>, String> {
    let vendor = firmware(donor, profile)?;
    let reset = window(place.reset_offset, place.stage.len(), donor.len(), "stage")?;
    let stage_size = u32::try_from(place.stage.len()).map_err(|_| "stage too large")?;
    clear_of(&vendor.kept, &reset, "stage")?;
    let ffs = place
        .ffs
        .map(|(offset, bytes)| {
            let ffs = window(offset, bytes.len(), donor.len(), "FFS")?;
            clear_of(&vendor.kept, &ffs, "FFS")?;
            clear_of(core::slice::from_ref(&reset), &ffs, "FFS")?;
            Ok::<_, String>((ffs, bytes))
        })
        .transpose()?;
    let nvram = place
        .nvram
        .map(|(offset, size, seed)| {
            if !offset.is_multiple_of(0x1000) || !size.is_multiple_of(0x1000) {
                return Err("the NVRAM store is not 4 KiB aligned".into());
            }
            let range = window(offset, size as usize, donor.len(), "NVRAM")?;
            clear_of(&vendor.kept, &range, "NVRAM")?;
            clear_of(core::slice::from_ref(&reset), &range, "NVRAM")?;
            if let Some((ffs_range, _)) = &ffs {
                clear_of(core::slice::from_ref(ffs_range), &range, "NVRAM")?;
            }
            if let Some(seed) = seed
                && seed.len() != range.len()
            {
                return Err("the NVRAM seed does not match its store size".into());
            }
            Ok::<_, String>((range, seed))
        })
        .transpose()?;

    let mut image = vec![0xff; donor.len()];
    for range in &vendor.kept {
        image[range.clone()].copy_from_slice(&donor[range.clone()]);
    }
    for &offset in &vendor.bios {
        modify_entries(&mut image, offset, |e: &mut BiosEntry| match e.kind {
            bios::RESET_IMAGE => {
                e.source.set(FLASH_RELATIVE | u64::from(place.reset_offset));
                e.size.set(stage_size);
                e.destination.set(place.reset_destination);
                e.flags = e.flags & !BiosEntry::COMPRESSED | BiosEntry::RESET | BiosEntry::COPY;
            }
            bios::APOB => e.destination.set(place.apob_destination),
            _ => {}
        })
        .ok_or_else(|| format!("BIOS directory {offset:#x} moved"))?;
    }
    image[reset.clone()].copy_from_slice(place.stage);
    if let Some((range, bytes)) = &ffs {
        image[range.clone()].copy_from_slice(bytes);
    }
    if let Some((range, Some(seed))) = &nvram {
        image[range.clone()].copy_from_slice(seed);
    }
    verify(donor, &image, profile, &vendor, &reset, place)?;
    Ok(image)
}

/// Read `image` back as the PSP does: the same firmware as `donor`'s, its
/// bytes the vendor's but the BIOS directories' `0x61` and `0x62` entries,
/// which name the APOB destination and the stage, and no other EFS where
/// the boot ROM looks for one.
fn verify(
    donor: &[u8],
    image: &[u8],
    profile: Profile,
    vendor: &Firmware,
    reset: &Range<usize>,
    place: &Placement<'_>,
) -> Result<(), String> {
    let composed = firmware(image, profile)?;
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
