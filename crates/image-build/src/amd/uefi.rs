//! The LZMA sections of the UEFI firmware volumes in a vendor flash image:
//! where vendor firmware keeps its drivers, and data such as the video BIOS.
//!
//! They are found by their GUID, not by walking the volumes: a vendor
//! image's padding and private volumes stay out of it. What a section says
//! about itself is not trusted: its data end where it does, and all of an
//! image's sections together expand to at most [`MAX_EXPANSION`].
use lzma_rust2::{LzmaReader, Read};
use zerocopy::{
    FromBytes, Immutable, KnownLayout, Unaligned,
    little_endian::{U16, U32, U64},
};

/// The attempts to expand a section, and what they may expand to together.
const MAX_SECTIONS: usize = 64;
pub const MAX_EXPANSION: usize = 128 << 20;
/// The memory of one decoder, mostly its dictionary.
const MAX_DECODER_KIB: u32 = 65 << 10;

/// EDK2's LZMA section GUID, `EE4E5898-3914-4259-9D6E-DC7BD79403CF`.
const LZMA: [u8; 16] = [
    0x98, 0x58, 0x4e, 0xee, 0x14, 0x39, 0x59, 0x42, 0x9d, 0x6e, 0xdc, 0x7b, 0xd7, 0x94, 0x03, 0xcf,
];

/// `EFI_GUID_DEFINED_SECTION` (PI 1.8, volume 3, 2.2.5.2.6) from its GUID
/// on, 20 bytes: the same behind both forms of the common header.
#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct GuidSection {
    guid: [u8; 16],
    /// Where the data start, from the section's start.
    data: U16,
    attributes: U16,
}
/// The type byte of a GUID-defined section.
const GUID_DEFINED: u8 = 0x02;

/// The header of an LZMA stream, 13 bytes.
#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct LzmaHeader {
    _properties: u8,
    _dictionary: U32,
    size: U64,
}

/// The LZMA stream of the section whose GUID is at `at`.
fn stream(rom: &[u8], at: usize) -> Option<&[u8]> {
    let (before, from_guid) = rom.split_at_checked(at)?;
    let (section, _) = GuidSection::ref_from_prefix(from_guid).ok()?;
    // The common header: a 24-bit size and the type. A section of 16 MiB or
    // more has all ones for the size, and the real one behind the type. That
    // form comes first: its size can look like the header of the other.
    let (header, size) = match before {
        [.., 0xff, 0xff, 0xff, GUID_DEFINED, a, b, c, d] => {
            (8, u32::from_le_bytes([*a, *b, *c, *d]))
        }
        [.., a, b, c, GUID_DEFINED] => (4, u32::from_le_bytes([*a, *b, *c, 0])),
        _ => return None,
    };
    let data = usize::from(section.data.get());
    if data < header + size_of::<GuidSection>() {
        return None;
    }
    rom.get(at.checked_sub(header)?..)?
        .get(data..usize::try_from(size).ok()?)
}

/// Expand `stream` to the size it says, no more than `budget`; gives what
/// it wrote, and takes it from `budget` also if the stream is a bad one.
fn expand(stream: &[u8], budget: &mut usize) -> Option<Vec<u8>> {
    const CHUNK: usize = 64 << 10;
    let (header, _) = LzmaHeader::ref_from_prefix(stream).ok()?;
    let size = usize::try_from(header.size.get()).ok()?;
    if size > *budget {
        return None;
    }
    let mut reader = LzmaReader::new_mem_limit(stream, MAX_DECODER_KIB, None).ok()?;
    let mut out = Vec::new();
    while out.len() < size {
        let start = out.len();
        let chunk = CHUNK.min(size - start);
        *budget -= chunk;
        out.resize(start + chunk, 0);
        reader.read_exact(&mut out[start..]).ok()?;
    }
    Some(out)
}

/// The LZMA sections of `rom` that expand, each with where its GUID is.
pub fn lzma_sections(rom: &[u8]) -> impl Iterator<Item = (usize, Vec<u8>)> + '_ {
    let mut budget = MAX_EXPANSION;
    rom.windows(LZMA.len())
        .enumerate()
        .filter(|(_, bytes)| *bytes == LZMA)
        .filter_map(|(at, _)| Some((at, stream(rom, at)?)))
        .take(MAX_SECTIONS)
        .filter_map(move |(at, stream)| Some((at, expand(stream, &mut budget)?)))
}
