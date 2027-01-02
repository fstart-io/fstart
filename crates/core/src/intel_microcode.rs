// SPDX-License-Identifier: MIT OR Apache-2.0
//! CPU-independent Intel update-record format, shared by packaging and loading.
//! Bounds/checksums are structural checks, NOT Intel signature authentication,
//! licensing, revision-floor policy or platform RNG approval.
use zerocopy::{
    FromBytes, Immutable, KnownLayout, Unaligned,
    byteorder::{LE, U32},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ufmt::derive::uDebug)]
pub enum Error {
    Truncated,
    Header,
    Size,
    Checksum,
    Extended,
}

/// Intel `IA32_PLATFORM_ID[52:50]` platform ID (0..=7).
///
/// Each microcode update carries an 8-bit processor-flags mask where bit `n`
/// matches a CPU whose `IA32_PLATFORM_ID[52:50]` equals `n`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PlatformId {
    Id0 = 0,
    Id1 = 1,
    Id2 = 2,
    Id3 = 3,
    Id4 = 4,
    Id5 = 5,
    Id6 = 6,
    Id7 = 7,
}

/// Set of Intel processor platform IDs (`IA32_PLATFORM_ID[52:50]`, 8 bits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "host", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "host", serde(transparent))]
pub struct PlatformFlags(u8);

impl PlatformFlags {
    /// Every platform ID (0..=7).
    pub const ALL: Self = Self(u8::MAX);

    /// A set containing the listed platform IDs.
    #[must_use]
    pub const fn of<const N: usize>(ids: [PlatformId; N]) -> Self {
        let mut bits = 0u8;
        let mut i = 0;
        while i < N {
            bits |= 1 << (ids[i] as u8);
            i += 1;
        }
        Self(bits)
    }

    /// Raw processor-flags mask from a microcode header or `IA32_PLATFORM_ID`.
    #[must_use]
    pub const fn from_bits(bits: u32) -> Self {
        Self(bits as u8)
    }

    /// Whether `self` and `other` share at least one platform ID.
    #[must_use]
    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
}

impl Default for PlatformFlags {
    fn default() -> Self {
        Self::ALL
    }
}

#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
struct Header {
    version: U32<LE>,
    revision: U32<LE>,
    date: U32<LE>,
    signature: U32<LE>,
    checksum: U32<LE>,
    loader: U32<LE>,
    flags: U32<LE>,
    data_size: U32<LE>,
    total_size: U32<LE>,
    /// Metadata size and minimum update revision in newer releases.
    reserved: [U32<LE>; 3],
}
const _: () = assert!(core::mem::size_of::<Header>() == 48);

#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
struct ExtendedHeader {
    count: U32<LE>,
    checksum: U32<LE>,
    reserved: [U32<LE>; 3],
}
const _: () = assert!(core::mem::size_of::<ExtendedHeader>() == 20);

#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
struct ExtendedSignature {
    signature: U32<LE>,
    flags: U32<LE>,
    checksum: U32<LE>,
}
const _: () = assert!(core::mem::size_of::<ExtendedSignature>() == 12);

fn checksum(bytes: &[u8]) -> u32 {
    <[U32<LE>]>::ref_from_bytes(bytes)
        .expect("validated four-byte-aligned length")
        .iter()
        .fold(0u32, |sum, word| sum.wrapping_add(word.get()))
}

fn extended_signatures(ext: &[u8]) -> Option<(&ExtendedHeader, &[ExtendedSignature])> {
    let (header, rest) = ExtendedHeader::ref_from_prefix(ext).ok()?;
    let count = header.count.get() as usize;
    let byte_len = count.checked_mul(core::mem::size_of::<ExtendedSignature>())?;
    let slice = rest.get(..byte_len)?;
    let entries = <[ExtendedSignature]>::ref_from_bytes(slice).ok()?;
    Some((header, entries))
}

#[derive(Debug, Clone, Copy)]
pub struct Record<'a> {
    pub offset: usize,
    bytes: &'a [u8],
    revision: u32,
    signature: u32,
    flags: u32,
    base_size: usize,
}
impl<'a> Record<'a> {
    pub fn bytes(self) -> &'a [u8] {
        self.bytes
    }
    /// The encrypted update data, after the header and before any extended
    /// signature table.
    pub fn data(self) -> &'a [u8] {
        &self.bytes[core::mem::size_of::<Header>()..self.base_size]
    }
    pub fn revision(self) -> u32 {
        self.revision
    }
    /// Whether the update is for a CPU, of any signature, on one of `platforms`.
    pub fn is_for_platforms(self, platforms: PlatformFlags) -> bool {
        let extended = extended_signatures(&self.bytes[self.base_size..])
            .map_or(&[][..], |(_, entries)| entries);
        let mask = extended
            .iter()
            .fold(self.flags, |flags, entry| flags | entry.flags.get());
        PlatformFlags::from_bits(mask).intersects(platforms)
    }
    pub fn matches(self, signature: u32, flags: u32) -> bool {
        if self.signature == signature && self.flags & flags != 0 {
            return true;
        }
        let ext = &self.bytes[self.base_size..];
        let Some((_, entries)) = extended_signatures(ext) else {
            return false;
        };
        entries
            .iter()
            .any(|entry| entry.signature.get() == signature && entry.flags.get() & flags != 0)
    }
}

pub struct Records<'a> {
    bytes: &'a [u8],
    offset: usize,
}
pub fn records(bytes: &[u8]) -> Records<'_> {
    Records { bytes, offset: 0 }
}
impl<'a> Iterator for Records<'a> {
    type Item = Result<Record<'a>, Error>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.bytes.is_empty() {
            return None;
        }
        let result = parse(self.bytes, self.offset);
        match &result {
            Ok(record) => {
                self.bytes = &self.bytes[record.bytes.len()..];
                self.offset += record.bytes.len();
            }
            Err(_) => self.bytes = &[],
        }
        Some(result)
    }
}
fn parse(bytes: &[u8], offset: usize) -> Result<Record<'_>, Error> {
    let (header, _) = Header::ref_from_prefix(bytes).map_err(|_| Error::Truncated)?;
    if header.version.get() != 1
        || header.loader.get() != 1
        || matches!(header.revision.get(), 0 | u32::MAX)
        || header.flags.get() & !0xff != 0
    {
        return Err(Error::Header);
    }
    let data = if header.data_size.get() == 0 {
        2000
    } else {
        header.data_size.get() as usize
    };
    let total = if header.total_size.get() == 0 {
        2048
    } else {
        header.total_size.get() as usize
    };
    let base = data
        .checked_add(core::mem::size_of::<Header>())
        .ok_or(Error::Size)?;
    if data % 4 != 0 || total % 1024 != 0 || base > total {
        return Err(Error::Size);
    }
    let bytes = bytes.get(..total).ok_or(Error::Truncated)?;
    if checksum(&bytes[..base]) != 0 {
        return Err(Error::Checksum);
    }
    let ext = &bytes[base..];
    if !ext.is_empty() {
        let (ext_header, entries) = extended_signatures(ext).ok_or(Error::Extended)?;
        if ext_header.reserved.iter().any(|v| v.get() != 0) || checksum(ext) != 0 {
            return Err(Error::Extended);
        }
        let original = header
            .signature
            .get()
            .wrapping_add(header.flags.get())
            .wrapping_add(header.checksum.get());
        for alias in entries {
            let alias_sum = alias
                .signature
                .get()
                .wrapping_add(alias.flags.get())
                .wrapping_add(alias.checksum.get());
            if alias.flags.get() & !0xff != 0 || alias_sum != original {
                return Err(Error::Extended);
            }
        }
    }
    Ok(Record {
        offset,
        bytes,
        revision: header.revision.get(),
        signature: header.signature.get(),
        flags: header.flags.get(),
        base_size: base,
    })
}
