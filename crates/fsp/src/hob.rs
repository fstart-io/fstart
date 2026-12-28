// SPDX-License-Identifier: MIT OR Apache-2.0
//! Hand-off blocks: the list of facts an FSP call leaves in memory.

use core::ptr::NonNull;
use zerocopy::{
    FromBytes, Immutable, KnownLayout, Unaligned,
    little_endian::{U16, U32, U64},
};

/// A GUID in its in-memory byte order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromBytes, Immutable, KnownLayout, Unaligned)]
#[repr(transparent)]
pub struct Guid(pub [u8; 16]);

impl Guid {
    /// Memory the FSP keeps for itself after memory init.
    pub const FSP_RESERVED_MEMORY: Self = Self([
        0x59, 0x97, 0xa7, 0x69, 0x73, 0x13, 0x67, 0x43, 0xa6, 0xc4, 0xc7, 0xf5, 0x9e, 0xfd, 0x98,
        0x6e,
    ]);
}

#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct Header {
    kind: U16,
    length: U16,
    _reserved: U32,
}

/// More than any FSP leaves; the memory it reserves is not much larger.
const MAX_LIST: usize = 16 << 20;

const HANDOFF: u16 = 1;
const RESOURCE: u16 = 3;
const EXTENSION: u16 = 4;
const END: u16 = 0xffff;

/// The first block: where the list ends.
#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct Handoff {
    header: Header,
    version: U32,
    boot_mode: U32,
    memory_top: U64,
    memory_bottom: U64,
    free_memory_top: U64,
    free_memory_bottom: U64,
    end: U64,
}

/// What an address range is, `EFI_RESOURCE_TYPE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceKind {
    Memory,
    MemoryMappedIo,
    ReservedMemory,
    Other(u32),
}

#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct RawResource {
    owner: Guid,
    kind: U32,
    attributes: U32,
    start: U64,
    length: U64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resource {
    pub owner: Guid,
    pub kind: ResourceKind,
    pub start: u64,
    pub length: u64,
}

impl From<&RawResource> for Resource {
    fn from(raw: &RawResource) -> Self {
        Self {
            owner: raw.owner,
            kind: match raw.kind.get() {
                0 => ResourceKind::Memory,
                1 => ResourceKind::MemoryMappedIo,
                5 => ResourceKind::ReservedMemory,
                other => ResourceKind::Other(other),
            },
            start: raw.start.get(),
            length: raw.length.get(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hob<'a> {
    Resource(Resource),
    /// Data whose layout the GUID names.
    Extension {
        guid: Guid,
        data: &'a [u8],
    },
    /// A block of another type.
    Other(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListError {
    /// The list does not start with a hand-off block, or that block's end is
    /// not after it.
    NoHandoff,
    /// A block is truncated, or the end marker is missing.
    Malformed,
}

/// A list of blocks, checked from its first block to its end marker.
#[derive(Debug, Clone, Copy)]
pub struct HobList<'a>(&'a [u8]);

impl<'a> HobList<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, ListError> {
        let (first, _) = Handoff::ref_from_prefix(bytes).map_err(|_| ListError::NoHandoff)?;
        if first.header.kind.get() != HANDOFF
            || usize::from(first.header.length.get()) < size_of::<Handoff>()
        {
            return Err(ListError::NoHandoff);
        }
        let mut rest = bytes;
        loop {
            let (kind, body, next) = split(rest).ok_or(ListError::Malformed)?;
            if kind == END {
                if !body.is_empty() {
                    return Err(ListError::Malformed);
                }
                return Ok(Self(&bytes[..bytes.len() - rest.len()]));
            }
            rest = next;
        }
    }

    /// The list an FSP call left at `address`.
    ///
    /// # Safety
    /// `address` must be the hand-off block of a list that nothing changes
    /// during `'a`, in mapped memory that goes on for an end marker after the
    /// end the block gives.
    pub unsafe fn at(address: usize) -> Result<Self, ListError> {
        const MARKER: usize = size_of::<Header>();
        let first = NonNull::new(core::ptr::with_exposed_provenance_mut::<Handoff>(address))
            .ok_or(ListError::NoHandoff)?;
        // SAFETY: the caller's hand-off block; `Handoff` is unaligned.
        let first = unsafe { first.as_ref() };
        if first.header.kind.get() != HANDOFF
            || usize::from(first.header.length.get()) < size_of::<Handoff>()
        {
            return Err(ListError::NoHandoff);
        }
        let end = usize::try_from(first.end.get())
            .ok()
            .filter(|end| {
                end.checked_sub(address)
                    .is_some_and(|length| length >= size_of::<Handoff>() && length <= MAX_LIST)
            })
            .ok_or(ListError::NoHandoff)?;
        // Whether the end address is the marker's start or its end differs, so
        // walk the blocks rather than slicing blindly past `end`.
        let mut at = address;
        while at == end || at.checked_add(MARKER).is_some_and(|next| next <= end) {
            // SAFETY: a block header inside the caller's list, or the marker
            // starting at `end`; `Header` is unaligned.
            let header = unsafe { &*core::ptr::with_exposed_provenance::<Header>(at) };
            let length = usize::from(header.length.get());
            let next = at.checked_add(length).ok_or(ListError::Malformed)?;
            if header.kind.get() == END {
                if length != MARKER || (at != end && next != end) {
                    return Err(ListError::Malformed);
                }
                // SAFETY: every block up to and including the marker was walked.
                return Self::parse(unsafe {
                    core::slice::from_raw_parts(
                        core::ptr::with_exposed_provenance(address),
                        next - address,
                    )
                });
            }
            if length < MARKER || next > end {
                return Err(ListError::Malformed);
            }
            at = next;
        }
        Err(ListError::Malformed)
    }

    /// Where the list is, for a later stage to find it again with
    /// [`HobList::at`].
    #[must_use]
    pub fn address(&self) -> usize {
        self.0.as_ptr().expose_provenance()
    }

    pub fn iter(&self) -> impl Iterator<Item = Hob<'a>> + use<'a> {
        let mut rest = self.0;
        core::iter::from_fn(move || {
            let (kind, body, next) = split(rest)?;
            rest = next;
            Some(match kind {
                RESOURCE => RawResource::ref_from_prefix(body)
                    .map_or(Hob::Other(kind), |(raw, _)| Hob::Resource(raw.into())),
                EXTENSION => {
                    Guid::ref_from_prefix(body).map_or(Hob::Other(kind), |(guid, data)| {
                        Hob::Extension { guid: *guid, data }
                    })
                }
                other => Hob::Other(other),
            })
        })
    }

    /// The range `owner` describes.
    #[must_use]
    pub fn resource(&self, owner: Guid) -> Option<Resource> {
        self.iter().find_map(|hob| match hob {
            Hob::Resource(resource) if resource.owner == owner => Some(resource),
            _ => None,
        })
    }

    /// The data of the first extension block named `name`.
    #[must_use]
    pub fn extension(&self, name: Guid) -> Option<&'a [u8]> {
        self.iter().find_map(|hob| match hob {
            Hob::Extension { guid, data } if guid == name => Some(data),
            _ => None,
        })
    }
}

/// The first block's type and body, and the bytes after it.
fn split(bytes: &[u8]) -> Option<(u16, &[u8], &[u8])> {
    let (header, _) = Header::ref_from_prefix(bytes).ok()?;
    let length = usize::from(header.length.get());
    let body = bytes.get(size_of::<Header>()..length)?;
    Some((header.kind.get(), body, &bytes[length..]))
}
