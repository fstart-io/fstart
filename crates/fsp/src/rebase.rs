// SPDX-License-Identifier: MIT OR Apache-2.0
//! In-place rebasing of Intel FSP 2.x 32-bit components (`FSP-M`, `FSP-S`).
//!
//! Shared between host (`fbuild`) and browser WASM (`fstart-image-web`).
//! Implements the UEFI PI Firmware Volume / FFS / TE / PE32 base relocation
//! and Intel `FSPP` patch-table rules matching Intel's `SplitFspBin.py`.

use crate::component::{Component, HEADER_IMAGE_BASE_OFFSET, HEADER_OFFSET, ImageError};
use zerocopy::{
    FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned,
    little_endian::{U16, U32, U64},
};

const FV_SIGNATURE: [u8; 4] = *b"_FVH";
const FVB2_ERASE_POLARITY: u32 = 1 << 11;

const FFS_FILETYPE_RAW: u8 = 0x01;
const FFS_FILETYPE_PAD: u8 = 0xf0;
const FFS_ATTRIB_LARGE_FILE: u8 = 0x01;
const FFS_ATTRIB_CHECKSUM: u8 = 0x40;

const SECTION_PE32: u8 = 0x10;
const SECTION_TE: u8 = 0x12;
const SECTION_FV_IMAGE: u8 = 0x17;
const SECTION_RAW: u8 = 0x19;

const IMAGE_FILE_MACHINE_I386: u16 = 0x014c;
const PE32_MAGIC: u16 = 0x010b;
const PE32_PLUS_MAGIC: u16 = 0x020b;
const PE_BASERELOC_INDEX: usize = 5;

const REL_BASED_ABSOLUTE: u16 = 0;
const REL_BASED_HIGHLOW: u16 = 3;
const REL_BASED_DIR64: u16 = 10;

const MAX_FV_DEPTH: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebaseError {
    Image(ImageError),
    UnalignedBase,
    AddressOverflow,
    InvalidFirmwareVolume,
    InvalidFfsFile,
    InvalidSection,
    InvalidPatchTable,
    InvalidExecutable,
    UnsupportedRelocation(u16),
    NestingTooDeep,
}

/// Signed address shift (`new_base - old_base`) applied to 32-bit and 64-bit
/// relocations and headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Delta(i64);

impl Delta {
    const fn new(old_base: u32, new_base: u32) -> Self {
        Self((new_base as i64) - (old_base as i64))
    }

    const fn is_zero(self) -> bool {
        self.0 == 0
    }

    const fn apply_u32(self, value: u32) -> u32 {
        value.wrapping_add(self.0 as u32)
    }

    const fn apply_u64(self, value: u64) -> u64 {
        value.wrapping_add(self.0 as u64)
    }
}

#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct FvHeader {
    _zero_vector: [u8; 16],
    _fs_guid: [u8; 16],
    fv_length: U64,
    signature: [u8; 4],
    attributes: U32,
    header_length: U16,
    _checksum: U16,
    ext_header_offset: U16,
    _reserved: u8,
    _revision: u8,
}

#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct FvExtHeader {
    _fv_name: [u8; 16],
    ext_header_size: U32,
}

#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct FfsFileHeader {
    name: [u8; 16],
    _header_checksum: u8,
    _file_checksum: u8,
    file_type: u8,
    attributes: u8,
    size: [u8; 3],
    _state: u8,
}

#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct SectionHeader {
    size: [u8; 3],
    section_type: u8,
}

#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct FspCommonHeader {
    signature: [u8; 4],
    header_length: U32,
}

#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct FspPatchTable {
    signature: [u8; 4],
    header_length: U16,
    _header_revision: u8,
    _reserved: u8,
    patch_entry_num: U32,
}

#[repr(C)]
#[derive(FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
struct DataDirectory {
    virtual_address: U32,
    size: U32,
}

#[repr(C)]
#[derive(FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
struct TeHeader {
    signature: [u8; 2],
    machine: U16,
    _number_of_sections: u8,
    _subsystem: u8,
    stripped_size: U16,
    _entry_point: U32,
    _base_of_code: U32,
    image_base: U64,
    base_reloc: DataDirectory,
    _debug: DataDirectory,
}

#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct DosHeader {
    magic: [u8; 2],
    _pad: [u8; 58],
    lfanew: U32,
}

#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct CoffHeader {
    _machine: U16,
    number_of_sections: U16,
    _timestamp: U32,
    _symbol_table: U32,
    _number_of_symbols: U32,
    size_of_optional_header: U16,
    _characteristics: U16,
}

#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct PeSectionHeader {
    _name: [u8; 8],
    _virtual_size: U32,
    virtual_address: U32,
    size_of_raw_data: U32,
    pointer_to_raw_data: U32,
    _rest: [u8; 16],
}

#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct RelocBlockHeader {
    page_rva: U32,
    block_size: U32,
}

struct FfsEntry {
    hdr_len: usize,
    file_size: usize,
    file_type: u8,
    attributes: u8,
}

struct SectionEntry {
    hdr_len: usize,
    sec_size: usize,
    section_type: u8,
}

const fn u24(bytes: [u8; 3]) -> usize {
    (bytes[0] as usize) | ((bytes[1] as usize) << 8) | ((bytes[2] as usize) << 16)
}

fn align_up(offset: usize, align: usize) -> Result<usize, RebaseError> {
    offset
        .checked_next_multiple_of(align)
        .ok_or(RebaseError::AddressOverflow)
}

fn read_le_u32(buf: &[u8], offset: usize) -> Result<u32, RebaseError> {
    let slice = buf.get(offset..).ok_or(RebaseError::InvalidExecutable)?;
    let (val, _) = U32::ref_from_prefix(slice).map_err(|_| RebaseError::InvalidExecutable)?;
    Ok(val.get())
}

fn patch_le_u32(
    buf: &mut [u8],
    offset: usize,
    f: impl FnOnce(u32) -> u32,
) -> Result<(), RebaseError> {
    let slice = buf
        .get_mut(offset..)
        .ok_or(RebaseError::InvalidExecutable)?;
    let (val, _) = U32::mut_from_prefix(slice).map_err(|_| RebaseError::InvalidExecutable)?;
    val.set(f(val.get()));
    Ok(())
}

fn patch_le_u64(
    buf: &mut [u8],
    offset: usize,
    f: impl FnOnce(u64) -> u64,
) -> Result<(), RebaseError> {
    let slice = buf
        .get_mut(offset..)
        .ok_or(RebaseError::InvalidExecutable)?;
    let (val, _) = U64::mut_from_prefix(slice).map_err(|_| RebaseError::InvalidExecutable)?;
    val.set(f(val.get()));
    Ok(())
}

/// Rebase a single 32-bit FSP component (`FSP-M` or `FSP-S`) in place to
/// `new_base`.
///
/// Updates every `TE` and `PE32` image across top-level and nested Firmware
/// Volumes, applies the `FSPP` patch table, writes `FSP_INFO_HEADER.ImageBase`,
/// and refreshes `FFS_ATTRIB_CHECKSUM` file checksums on modified FFS files.
pub fn rebase_in_place(component: &mut [u8], new_base: u32) -> Result<(), RebaseError> {
    if new_base & 0xfff != 0 {
        return Err(RebaseError::UnalignedBase);
    }
    let parsed = Component::parse(component).map_err(RebaseError::Image)?;
    let image_size = parsed.bytes().len();
    if image_size != component.len() {
        return Err(RebaseError::Image(ImageError::OutOfBounds));
    }
    let image_size_u32 = u32::try_from(image_size).map_err(|_| RebaseError::AddressOverflow)?;
    if new_base.checked_add(image_size_u32).is_none() {
        return Err(RebaseError::AddressOverflow);
    }
    let delta = Delta::new(parsed.base(), new_base);

    // 1. Validate top-level FV boundaries and locate the mandatory FSPP table.
    let mut fv_offset = 0usize;
    let mut fv_count = 0usize;
    while fv_offset < image_size {
        let fv_len = parse_fv_bounds(&component[fv_offset..])?;
        fv_offset = fv_offset
            .checked_add(fv_len)
            .ok_or(RebaseError::InvalidFirmwareVolume)?;
        fv_count += 1;
    }
    if fv_count == 0 || fv_offset != image_size {
        return Err(RebaseError::InvalidFirmwareVolume);
    }
    let (table_offset, entry_count) = find_patch_table(component)?;

    // 2. Rebase TE/PE32 sections in all top-level and nested FVs.
    let mut pos = 0usize;
    while pos < image_size {
        let fv_len = parse_fv_bounds(&component[pos..])?;
        rebase_fv(&mut component[pos..pos + fv_len], delta, 0)?;
        pos += fv_len;
    }

    // 3. Apply FSPP patch table entries and update FSP_INFO_HEADER.ImageBase.
    apply_patch_table(component, table_offset, entry_count, delta)?;
    if !delta.is_zero() {
        patch_le_u32(component, HEADER_OFFSET + HEADER_IMAGE_BASE_OFFSET, |_| {
            new_base
        })?;
    }

    // 4. Refresh FFS file checksums when FFS_ATTRIB_CHECKSUM is set.
    if !delta.is_zero() {
        let mut pos = 0usize;
        while pos < image_size {
            let fv_len = parse_fv_bounds(&component[pos..])?;
            refresh_fv_checksums(&mut component[pos..pos + fv_len], 0)?;
            pos += fv_len;
        }
    }

    // Confirm the rebased header still parses cleanly at the new base.
    let verified = Component::parse(component).map_err(RebaseError::Image)?;
    if verified.base() != new_base {
        return Err(RebaseError::Image(ImageError::WrongAddress {
            expected: new_base,
        }));
    }
    Ok(())
}

fn parse_fv_bounds(buf: &[u8]) -> Result<usize, RebaseError> {
    let (hdr, _) =
        FvHeader::ref_from_prefix(buf).map_err(|_| RebaseError::InvalidFirmwareVolume)?;
    if hdr.signature != FV_SIGNATURE {
        return Err(RebaseError::InvalidFirmwareVolume);
    }
    let fv_len =
        usize::try_from(hdr.fv_length.get()).map_err(|_| RebaseError::InvalidFirmwareVolume)?;
    let hdr_len = usize::from(hdr.header_length.get());
    if hdr_len < size_of::<FvHeader>() || fv_len < hdr_len || fv_len > buf.len() {
        return Err(RebaseError::InvalidFirmwareVolume);
    }
    Ok(fv_len)
}

fn fv_first_ffs_offset(fv: &[u8]) -> Result<(usize, u8), RebaseError> {
    let (hdr, _) = FvHeader::ref_from_prefix(fv).map_err(|_| RebaseError::InvalidFirmwareVolume)?;
    let erased = if hdr.attributes.get() & FVB2_ERASE_POLARITY != 0 {
        0xff
    } else {
        0x00
    };
    let ext_off = usize::from(hdr.ext_header_offset.get());
    let start = if ext_off != 0 {
        let ext_slice = fv
            .get(ext_off..)
            .ok_or(RebaseError::InvalidFirmwareVolume)?;
        let (ext, _) = FvExtHeader::ref_from_prefix(ext_slice)
            .map_err(|_| RebaseError::InvalidFirmwareVolume)?;
        let ext_size = usize::try_from(ext.ext_header_size.get())
            .map_err(|_| RebaseError::InvalidFirmwareVolume)?;
        if ext_size < size_of::<FvExtHeader>() {
            return Err(RebaseError::InvalidFirmwareVolume);
        }
        ext_off
            .checked_add(ext_size)
            .ok_or(RebaseError::InvalidFirmwareVolume)?
    } else {
        usize::from(hdr.header_length.get())
    };
    let aligned = align_up(start, 8)?;
    if aligned > fv.len() {
        return Err(RebaseError::InvalidFirmwareVolume);
    }
    Ok((aligned, erased))
}

fn parse_ffs_header(fv: &[u8], offset: usize, erased: u8) -> Result<Option<FfsEntry>, RebaseError> {
    let rest = match fv.get(offset..) {
        Some(rest) if rest.len() >= size_of::<FfsFileHeader>() => rest,
        _ => return Ok(None),
    };
    let (hdr, after_hdr) =
        FfsFileHeader::ref_from_prefix(rest).map_err(|_| RebaseError::InvalidFfsFile)?;
    if hdr.name == [erased; 16] && hdr.size == [erased; 3] {
        return Ok(None);
    }
    let size24 = u24(hdr.size);
    let (hdr_len, file_size) = if (hdr.attributes & FFS_ATTRIB_LARGE_FILE) != 0 && size24 == 0 {
        let (ext_size, _) =
            U64::ref_from_prefix(after_hdr).map_err(|_| RebaseError::InvalidFfsFile)?;
        let ext_size = usize::try_from(ext_size.get()).map_err(|_| RebaseError::InvalidFfsFile)?;
        (size_of::<FfsFileHeader>() + size_of::<U64>(), ext_size)
    } else {
        (size_of::<FfsFileHeader>(), size24)
    };
    if file_size < hdr_len
        || offset
            .checked_add(file_size)
            .is_none_or(|end| end > fv.len())
    {
        return Err(RebaseError::InvalidFfsFile);
    }
    Ok(Some(FfsEntry {
        hdr_len,
        file_size,
        file_type: hdr.file_type,
        attributes: hdr.attributes,
    }))
}

fn parse_section_header(file: &[u8], offset: usize) -> Result<Option<SectionEntry>, RebaseError> {
    let rest = match file.get(offset..) {
        Some(rest) if rest.len() >= size_of::<SectionHeader>() => rest,
        _ => return Ok(None),
    };
    let (hdr, after_hdr) =
        SectionHeader::ref_from_prefix(rest).map_err(|_| RebaseError::InvalidSection)?;
    let size24 = u24(hdr.size);
    let (hdr_len, sec_size) = if size24 == 0xff_ffff {
        let (ext_size, _) =
            U32::ref_from_prefix(after_hdr).map_err(|_| RebaseError::InvalidSection)?;
        let ext_size = usize::try_from(ext_size.get()).map_err(|_| RebaseError::InvalidSection)?;
        (size_of::<SectionHeader>() + size_of::<U32>(), ext_size)
    } else {
        (size_of::<SectionHeader>(), size24)
    };
    if sec_size < hdr_len
        || offset
            .checked_add(sec_size)
            .is_none_or(|end| end > file.len())
    {
        return Err(RebaseError::InvalidSection);
    }
    Ok(Some(SectionEntry {
        hdr_len,
        sec_size,
        section_type: hdr.section_type,
    }))
}

/// Locate the mandatory `FSPP` patch table inside the first FV's first FFS
/// file's `RAW` section, returning `(entries_offset, entry_count)`.
fn find_patch_table(component: &[u8]) -> Result<(usize, usize), RebaseError> {
    let fv_len = parse_fv_bounds(component)?;
    let fv = &component[..fv_len];
    let (ffs_off, erased) = fv_first_ffs_offset(fv)?;
    let Some(ffs) = parse_ffs_header(fv, ffs_off, erased)? else {
        return Err(RebaseError::InvalidPatchTable);
    };
    let file = &fv[ffs_off..ffs_off + ffs.file_size];
    let Some(sec) = parse_section_header(file, ffs.hdr_len)? else {
        return Err(RebaseError::InvalidPatchTable);
    };
    if sec.section_type != SECTION_RAW {
        return Err(RebaseError::InvalidPatchTable);
    }
    let raw_start = ffs_off + ffs.hdr_len + sec.hdr_len;
    let raw_end = ffs_off + ffs.hdr_len + sec.sec_size;
    if raw_start != HEADER_OFFSET || raw_end > component.len() {
        return Err(RebaseError::InvalidPatchTable);
    }

    let mut cursor = raw_start;
    while cursor
        .checked_add(size_of::<FspCommonHeader>())
        .is_some_and(|end| end <= raw_end)
    {
        let (common, _) = FspCommonHeader::ref_from_prefix(&component[cursor..raw_end])
            .map_err(|_| RebaseError::InvalidPatchTable)?;
        if common.signature == *b"FSPP" {
            let (table, _) = FspPatchTable::ref_from_prefix(&component[cursor..raw_end])
                .map_err(|_| RebaseError::InvalidPatchTable)?;
            let table_hdr_len = usize::from(table.header_length.get());
            if table_hdr_len < size_of::<FspPatchTable>() {
                return Err(RebaseError::InvalidPatchTable);
            }
            let entries_off = cursor
                .checked_add(size_of::<FspPatchTable>())
                .ok_or(RebaseError::InvalidPatchTable)?;
            let count = usize::try_from(table.patch_entry_num.get())
                .map_err(|_| RebaseError::InvalidPatchTable)?;
            let entries_bytes = count
                .checked_mul(size_of::<U32>())
                .ok_or(RebaseError::InvalidPatchTable)?;
            let entries_end = entries_off
                .checked_add(entries_bytes)
                .ok_or(RebaseError::InvalidPatchTable)?;
            if entries_end > raw_end {
                return Err(RebaseError::InvalidPatchTable);
            }
            return Ok((entries_off, count));
        }
        let len = usize::try_from(common.header_length.get())
            .map_err(|_| RebaseError::InvalidPatchTable)?;
        if len < size_of::<FspCommonHeader>() {
            return Err(RebaseError::InvalidPatchTable);
        }
        cursor = align_up(
            cursor
                .checked_add(len)
                .ok_or(RebaseError::InvalidPatchTable)?,
            4,
        )?;
    }
    Err(RebaseError::InvalidPatchTable)
}

fn apply_patch_table(
    component: &mut [u8],
    entries_offset: usize,
    count: usize,
    delta: Delta,
) -> Result<(), RebaseError> {
    let image_size = component.len();
    // Validate every entry before writing so malformed tables never partially mutate.
    for i in 0..count {
        let entry = read_le_u32(component, entries_offset + i * size_of::<U32>())
            .map_err(|_| RebaseError::InvalidPatchTable)?;
        let _ = decode_patch_offset(entry, image_size)?;
    }
    if delta.is_zero() {
        return Ok(());
    }
    for i in 0..count {
        let entry = read_le_u32(component, entries_offset + i * size_of::<U32>())
            .map_err(|_| RebaseError::InvalidPatchTable)?;
        let target = decode_patch_offset(entry, image_size)?;
        patch_le_u32(component, target, |v| delta.apply_u32(v))?;
    }
    Ok(())
}

fn decode_patch_offset(entry: u32, image_size: usize) -> Result<usize, RebaseError> {
    let ptype = (entry >> 24) & 0x0f;
    if ptype != 0x00 && ptype != 0x0f {
        return Err(RebaseError::InvalidPatchTable);
    }
    let low24 = (entry & 0x00ff_ffff) as usize;
    let offset = if (entry & 0x8000_0000) != 0 {
        let back = 0x0100_0000usize - low24;
        image_size
            .checked_sub(back)
            .ok_or(RebaseError::InvalidPatchTable)?
    } else {
        low24
    };
    if offset
        .checked_add(size_of::<U32>())
        .is_none_or(|end| end > image_size)
    {
        return Err(RebaseError::InvalidPatchTable);
    }
    Ok(offset)
}

fn rebase_fv(fv: &mut [u8], delta: Delta, depth: usize) -> Result<(), RebaseError> {
    if depth > MAX_FV_DEPTH {
        return Err(RebaseError::NestingTooDeep);
    }
    let (mut offset, erased) = fv_first_ffs_offset(fv)?;
    while let Some(ffs) = parse_ffs_header(fv, offset, erased)? {
        if ffs.file_type != FFS_FILETYPE_PAD && ffs.file_type != FFS_FILETYPE_RAW {
            let file = &mut fv[offset..offset + ffs.file_size];
            let mut sec_off = ffs.hdr_len;
            while let Some(sec) = parse_section_header(file, sec_off)? {
                let body = &mut file[sec_off + sec.hdr_len..sec_off + sec.sec_size];
                match sec.section_type {
                    SECTION_TE => rebase_te(body, delta)?,
                    SECTION_PE32 => rebase_pe(body, delta)?,
                    SECTION_FV_IMAGE => {
                        let child_len = parse_fv_bounds(body)?;
                        rebase_fv(&mut body[..child_len], delta, depth + 1)?;
                    }
                    _ => {}
                }
                sec_off = align_up(sec_off + sec.sec_size, 4)?;
            }
        }
        offset = align_up(offset + ffs.file_size, 8)?;
    }
    Ok(())
}

fn refresh_fv_checksums(fv: &mut [u8], depth: usize) -> Result<(), RebaseError> {
    if depth > MAX_FV_DEPTH {
        return Err(RebaseError::NestingTooDeep);
    }
    let (mut offset, erased) = fv_first_ffs_offset(fv)?;
    while let Some(ffs) = parse_ffs_header(fv, offset, erased)? {
        if ffs.file_type != FFS_FILETYPE_PAD && ffs.file_type != FFS_FILETYPE_RAW {
            let file = &mut fv[offset..offset + ffs.file_size];
            let mut sec_off = ffs.hdr_len;
            while let Some(sec) = parse_section_header(file, sec_off)? {
                if sec.section_type == SECTION_FV_IMAGE {
                    let body = &mut file[sec_off + sec.hdr_len..sec_off + sec.sec_size];
                    let child_len = parse_fv_bounds(body)?;
                    refresh_fv_checksums(&mut body[..child_len], depth + 1)?;
                }
                sec_off = align_up(sec_off + sec.sec_size, 4)?;
            }
        }
        if (ffs.attributes & FFS_ATTRIB_CHECKSUM) != 0 {
            let data = &fv[offset + ffs.hdr_len..offset + ffs.file_size];
            let sum = data.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
            // Offset 17 in EFI_FFS_FILE_HEADER is IntegrityCheck.Checksum.File.
            fv[offset + 17] = 0u8.wrapping_sub(sum);
        }
        offset = align_up(offset + ffs.file_size, 8)?;
    }
    Ok(())
}

fn rebase_te(image: &mut [u8], delta: Delta) -> Result<(), RebaseError> {
    let (hdr, _) = TeHeader::ref_from_prefix(image).map_err(|_| RebaseError::InvalidExecutable)?;
    if hdr.signature != *b"VZ" || hdr.machine.get() != IMAGE_FILE_MACHINE_I386 {
        return Err(RebaseError::InvalidExecutable);
    }
    let adjust = (size_of::<TeHeader>() as i64) - i64::from(hdr.stripped_size.get());
    let reloc_size =
        usize::try_from(hdr.base_reloc.size.get()).map_err(|_| RebaseError::InvalidExecutable)?;
    let reloc_rva = hdr.base_reloc.virtual_address.get();
    if reloc_size == 0 && reloc_rva == 0 && !delta.is_zero() {
        return Err(RebaseError::InvalidExecutable);
    }

    let translate = |buf: &[u8], rva: u32| -> Result<usize, RebaseError> {
        let off = i64::from(rva) + adjust;
        usize::try_from(off)
            .ok()
            .filter(|&o| o >= size_of::<TeHeader>() && o <= buf.len())
            .ok_or(RebaseError::InvalidExecutable)
    };

    if reloc_size > 0 {
        let reloc_start = translate(image, reloc_rva)?;
        let reloc_end = reloc_start
            .checked_add(reloc_size)
            .filter(|&end| end <= image.len())
            .ok_or(RebaseError::InvalidExecutable)?;
        apply_reloc_blocks(image, reloc_start, reloc_end, delta, &translate)?;
    }

    if !delta.is_zero() {
        let (hdr_mut, _) =
            TeHeader::mut_from_prefix(image).map_err(|_| RebaseError::InvalidExecutable)?;
        hdr_mut
            .image_base
            .set(delta.apply_u64(hdr_mut.image_base.get()));
    }
    Ok(())
}

fn rebase_pe(image: &mut [u8], delta: Delta) -> Result<(), RebaseError> {
    let (dos, _) = DosHeader::ref_from_prefix(image).map_err(|_| RebaseError::InvalidExecutable)?;
    if dos.magic != *b"MZ" {
        return Err(RebaseError::InvalidExecutable);
    }
    let pe_off = usize::try_from(dos.lfanew.get()).map_err(|_| RebaseError::InvalidExecutable)?;
    let sig = image
        .get(
            pe_off
                ..pe_off
                    .checked_add(4)
                    .ok_or(RebaseError::InvalidExecutable)?,
        )
        .ok_or(RebaseError::InvalidExecutable)?;
    if sig != *b"PE\0\0" {
        return Err(RebaseError::InvalidExecutable);
    }
    let coff_off = pe_off + 4;
    let (coff, _) = CoffHeader::ref_from_prefix(
        image
            .get(coff_off..)
            .ok_or(RebaseError::InvalidExecutable)?,
    )
    .map_err(|_| RebaseError::InvalidExecutable)?;
    let opt_off = coff_off + size_of::<CoffHeader>();
    let opt_size = usize::from(coff.size_of_optional_header.get());
    let sec_table_off = opt_off
        .checked_add(opt_size)
        .filter(|&off| off <= image.len())
        .ok_or(RebaseError::InvalidExecutable)?;
    let num_sections = usize::from(coff.number_of_sections.get());
    let sec_table_end = sec_table_off
        .checked_add(
            num_sections
                .checked_mul(size_of::<PeSectionHeader>())
                .ok_or(RebaseError::InvalidExecutable)?,
        )
        .filter(|&end| end <= image.len())
        .ok_or(RebaseError::InvalidExecutable)?;

    let opt = &image[opt_off..sec_table_off];
    let (magic, _) = U16::ref_from_prefix(opt).map_err(|_| RebaseError::InvalidExecutable)?;
    let (image_base_off, is_pe32_plus, size_of_headers, num_rva_off, data_dir_off) =
        match magic.get() {
            PE32_MAGIC => (28usize, false, read_le_u32(opt, 60)?, 92usize, 96usize),
            PE32_PLUS_MAGIC => (24usize, true, read_le_u32(opt, 60)?, 108usize, 112usize),
            _ => return Err(RebaseError::InvalidExecutable),
        };
    let num_rva = usize::try_from(read_le_u32(opt, num_rva_off)?)
        .map_err(|_| RebaseError::InvalidExecutable)?;
    let reloc_dir_off = data_dir_off + PE_BASERELOC_INDEX * size_of::<DataDirectory>();
    if num_rva <= PE_BASERELOC_INDEX
        || reloc_dir_off
            .checked_add(size_of::<DataDirectory>())
            .is_none_or(|end| end > opt.len())
    {
        return Err(RebaseError::InvalidExecutable);
    }
    let (dir, _) = DataDirectory::ref_from_prefix(&opt[reloc_dir_off..])
        .map_err(|_| RebaseError::InvalidExecutable)?;
    let reloc_rva = dir.virtual_address.get();
    let reloc_size = usize::try_from(dir.size.get()).map_err(|_| RebaseError::InvalidExecutable)?;
    if reloc_size == 0 && reloc_rva == 0 && !delta.is_zero() {
        return Err(RebaseError::InvalidExecutable);
    }

    // Capture section table bounds as a pure slice view before mutable relocation.
    let sec_bytes_range = sec_table_off..sec_table_end;
    let translate_rva = |buf: &[u8], rva: u32| -> Result<usize, RebaseError> {
        if rva < size_of_headers {
            return usize::try_from(rva)
                .ok()
                .filter(|&o| o <= buf.len())
                .ok_or(RebaseError::InvalidExecutable);
        }
        let table = &buf[sec_bytes_range.clone()];
        for chunk in table.as_chunks::<{ size_of::<PeSectionHeader>() }>().0 {
            let (sec, _) = PeSectionHeader::ref_from_prefix(chunk)
                .map_err(|_| RebaseError::InvalidExecutable)?;
            let va = sec.virtual_address.get();
            let raw_size = sec.size_of_raw_data.get();
            if rva >= va && rva - va < raw_size {
                let raw_ptr = sec.pointer_to_raw_data.get();
                let off = raw_ptr
                    .checked_add(rva - va)
                    .ok_or(RebaseError::InvalidExecutable)?;
                return usize::try_from(off)
                    .ok()
                    .filter(|&o| o <= buf.len())
                    .ok_or(RebaseError::InvalidExecutable);
            }
        }
        Err(RebaseError::InvalidExecutable)
    };

    if reloc_size > 0 {
        let reloc_start = translate_rva(image, reloc_rva)?;
        let reloc_end = reloc_start
            .checked_add(reloc_size)
            .filter(|&end| end <= image.len())
            .ok_or(RebaseError::InvalidExecutable)?;
        apply_reloc_blocks(image, reloc_start, reloc_end, delta, &translate_rva)?;
    }

    if !delta.is_zero() {
        let abs_base_off = opt_off + image_base_off;
        if is_pe32_plus {
            patch_le_u64(image, abs_base_off, |v| delta.apply_u64(v))?;
        } else {
            patch_le_u32(image, abs_base_off, |v| delta.apply_u32(v))?;
        }
    }
    Ok(())
}

fn apply_reloc_blocks(
    image: &mut [u8],
    reloc_start: usize,
    reloc_end: usize,
    delta: Delta,
    translate: &impl Fn(&[u8], u32) -> Result<usize, RebaseError>,
) -> Result<(), RebaseError> {
    let mut pos = reloc_start;
    while pos < reloc_end {
        pos = align_up(pos, 4)?;
        if pos >= reloc_end {
            break;
        }
        let (blk, _) = RelocBlockHeader::ref_from_prefix(
            image
                .get(pos..reloc_end)
                .ok_or(RebaseError::InvalidExecutable)?,
        )
        .map_err(|_| RebaseError::InvalidExecutable)?;
        let page_rva = blk.page_rva.get();
        let blk_size =
            usize::try_from(blk.block_size.get()).map_err(|_| RebaseError::InvalidExecutable)?;
        let entries_start = pos
            .checked_add(size_of::<RelocBlockHeader>())
            .ok_or(RebaseError::InvalidExecutable)?;
        let entries_end = pos
            .checked_add(blk_size)
            .filter(|&end| end <= reloc_end && end >= entries_start && blk_size.is_multiple_of(2))
            .ok_or(RebaseError::InvalidExecutable)?;
        let mut cursor = entries_start;
        while cursor < entries_end {
            let entry = u16::from_le_bytes([image[cursor], image[cursor + 1]]);
            cursor += 2;
            let rtype = entry >> 12;
            let roff = u32::from(entry & 0x0fff);
            match rtype {
                REL_BASED_ABSOLUTE => continue,
                REL_BASED_HIGHLOW => {
                    let rva = page_rva
                        .checked_add(roff)
                        .ok_or(RebaseError::InvalidExecutable)?;
                    let target = translate(image, rva)?;
                    if !delta.is_zero() {
                        patch_le_u32(image, target, |v| delta.apply_u32(v))?;
                    } else {
                        let _ = read_le_u32(image, target)?;
                    }
                }
                REL_BASED_DIR64 => {
                    let rva = page_rva
                        .checked_add(roff)
                        .ok_or(RebaseError::InvalidExecutable)?;
                    let target = translate(image, rva)?;
                    if !delta.is_zero() {
                        patch_le_u64(image, target, |v| delta.apply_u64(v))?;
                    } else {
                        let slice = image.get(target..).ok_or(RebaseError::InvalidExecutable)?;
                        let _ = U64::ref_from_prefix(slice)
                            .map_err(|_| RebaseError::InvalidExecutable)?;
                    }
                }
                other => return Err(RebaseError::UnsupportedRelocation(other)),
            }
        }
        pos = entries_end;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::{Kind, components};
    use std::path::Path;
    use std::string::String;
    use std::vec::Vec;

    fn fsp_path(rel: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../3rdparty/fsp")
            .join(rel)
    }

    fn hex(digest: [u8; 32]) -> String {
        let mut s = String::with_capacity(64);
        for b in digest {
            use core::fmt::Write;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    }

    #[test]
    fn public_fsp_m_and_s_match_intel_splitfspbin_and_round_trip() {
        // Expected SHA-256 digests produced by Intel's `3rdparty/fsp/Tools/SplitFspBin.py`
        // when rebasing each split component to `0xff55_2000`, covering TE images
        // (Raptor Lake P/S) and a real nonempty `0xffff_fffc` FSPP patch table
        // (Apollo Lake).
        const CASES: &[(&str, &str, &str)] = &[
            (
                "RaptorLakeFspBinPkg/Client/RaptorLakeP/Fsp.fd",
                "5fe5227cac3c65d0ae09bd5ebadc381b781f8c03e0c4b0787c7126ae00ec0bb8",
                "34634351116f5c2db95e54757853047afb416dfd6e31393d3bd176064f9cad31",
            ),
            (
                "RaptorLakeFspBinPkg/Client/RaptorLakeS/Fsp.fd",
                "a10efb071e33f0c06129010f343f5e31e836bbe143060e00e3ec5ce56d62e8a0",
                "0c9ae46b9a619775f0b5643afcd5e4f31945ce5ee64e071d92743faa7ada1491",
            ),
            (
                "ApolloLakeFspBinPkg/FspBin/Fsp.fd",
                "93a7890948e5e7a74aa80700e4d10213c93c0fffe8b292d82a8212d6a841ece7",
                "4e9e107117513456192c99b251d0004991c2a831f1effff76ae37d6aff3d1f35",
            ),
        ];

        for &(rel, expected_m, expected_s) in CASES {
            let path = fsp_path(rel);
            let fd = std::fs::read(&path).unwrap_or_else(|e| {
                panic!("missing FSP submodule fixture {}: {e}", path.display())
            });
            let mut tested = 0usize;
            for (_, comp) in components(&fd) {
                let expected_sha = match comp.kind() {
                    Kind::Memory => expected_m,
                    Kind::Silicon => expected_s,
                    Kind::TempRam => continue,
                };
                let orig: Vec<u8> = comp.bytes().to_vec();
                let old_base = comp.base();
                let entry_offset = comp.entry_point().unwrap() - old_base;
                let notify_offset =
                    (comp.kind() == Kind::Silicon).then(|| comp.notify_phase().unwrap() - old_base);

                // Rebase to the pinned SplitFspBin.py reference address and verify exact digest.
                let mut ref_buf = orig.clone();
                rebase_in_place(&mut ref_buf, 0xff55_2000).unwrap();
                assert_eq!(
                    hex(fstart_crypto::digest::hash_sha256(&ref_buf)),
                    expected_sha,
                    "{rel} {:?} diverged from Intel SplitFspBin.py output",
                    comp.kind()
                );

                // Rebase across typical Slot A and Slot B addresses and round-trip back.
                for target_base in [0xff00_1000u32, 0xff55_2000u32, 0xffaa_3000u32] {
                    let mut buf = orig.clone();
                    rebase_in_place(&mut buf, target_base).unwrap();
                    assert_ne!(buf, orig, "{rel} {:?} should change bytes", comp.kind());
                    let rebased = Component::parse(&buf).unwrap();
                    assert_eq!(rebased.base(), target_base);
                    assert_eq!(rebased.entry_point().unwrap(), target_base + entry_offset);
                    if let Some(notify) = notify_offset {
                        assert_eq!(rebased.notify_phase().unwrap(), target_base + notify);
                    }
                    rebase_in_place(&mut buf, old_base).unwrap();
                    assert_eq!(
                        buf,
                        orig,
                        "{rel} {:?} round-trip from {target_base:#x} differed",
                        comp.kind()
                    );
                }

                // Unaligned and overflowing bases are rejected.
                let mut buf = orig.clone();
                assert_eq!(
                    rebase_in_place(&mut buf, 0xff00_1004),
                    Err(RebaseError::UnalignedBase)
                );
                assert_eq!(
                    rebase_in_place(&mut buf, 0xffff_f000),
                    Err(RebaseError::AddressOverflow)
                );
                tested += 1;
            }
            assert_eq!(tested, 2, "{rel} should contain both FSP-M and FSP-S");
        }
    }
}
