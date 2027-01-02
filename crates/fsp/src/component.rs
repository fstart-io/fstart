// SPDX-License-Identifier: MIT OR Apache-2.0
//! `FSP_INFO_HEADER`: what an FSP component is and where its entries are.

use tock_registers::{LocalRegisterCopy, register_bitfields};
use zerocopy::{
    FromBytes, Immutable, KnownLayout, Unaligned,
    little_endian::{U16, U32},
};

register_bitfields![u16,
    /// `ImageAttribute` in `FSP_INFO_HEADER`, offset 0x20 (16-bit).
    ImageAttribute [
        /// Set on 64-bit FSP components (from header revision 7).
        SIXTY_FOUR_BIT OFFSET(2) NUMBITS(1) []
    ],
    /// `ComponentAttribute` in `FSP_INFO_HEADER`, offset 0x22 (16-bit).
    ComponentAttribute [
        KIND OFFSET(12) NUMBITS(4) [
            TempRam = 1,
            Memory = 2,
            Silicon = 3
        ]
    ]
];

/// Every component's header follows its firmware volume, FFS file and raw
/// section headers.
pub(crate) const HEADER_OFFSET: usize = 0x94;
/// Offset of `image_base` inside `FSP_INFO_HEADER`.
pub(crate) const HEADER_IMAGE_BASE_OFFSET: usize = core::mem::offset_of!(Header, image_base);
/// Components are whole flash pages of an FSP image.
const PAGE: usize = 0x1000;

#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct Header {
    signature: [u8; 4],
    length: U32,
    _reserved0: [u8; 2],
    _spec_version: u8,
    revision: u8,
    image_revision: U32,
    image_id: [u8; 8],
    image_size: U32,
    image_base: U32,
    image_attribute: U16,
    component_attribute: U16,
    config_offset: U32,
    config_size: U32,
    _reserved1: U32,
    temp_ram_init: U32,
    _reserved2: U32,
    notify_phase: U32,
    memory_init: U32,
    temp_ram_exit: U32,
    silicon_init: U32,
}

/// Fields from header revision 6 on.
#[repr(C)]
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
struct HeaderTail {
    _multi_phase_silicon_init: U32,
    extended_image_revision: U16,
}

/// Where the reset path, which cannot parse, finds the header's fields.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub(crate) const TEMP_RAM_INIT_OFFSET: usize =
    HEADER_OFFSET + core::mem::offset_of!(Header, temp_ram_init);
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub(crate) const IMAGE_BASE_OFFSET: usize =
    HEADER_OFFSET + core::mem::offset_of!(Header, image_base);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    TempRam,
    Memory,
    Silicon,
}

impl Kind {
    #[must_use]
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::TempRam => "fsp-t",
            Self::Memory => "fsp-m",
            Self::Silicon => "fsp-s",
        }
    }

    #[must_use]
    pub fn from_file_name(name: &str) -> Option<Self> {
        match name {
            "fsp-t" => Some(Self::TempRam),
            "fsp-m" => Some(Self::Memory),
            "fsp-s" => Some(Self::Silicon),
            _ => None,
        }
    }
}

/// Which FSP build a component belongs to. The layout of its configuration
/// (UPD) is only known for the build it was generated from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub image_id: [u8; 8],
    pub image_revision: u32,
    pub extended_image_revision: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageError {
    /// No `FSPH` header where a component has it.
    NoHeader,
    UnknownKind(u8),
    /// A 64-bit FSP; its calls and pointers differ.
    SixtyFourBit,
    /// The header describes ranges outside the component.
    OutOfBounds,
    /// The component does not have the entry point.
    NoEntry,
    /// Not the build the configuration was generated for.
    WrongBuild(Identity),
    /// The image is not at the address it was linked or relocated to.
    WrongAddress {
        expected: u32,
    },
}

#[derive(Clone, Copy)]
pub struct Component<'a> {
    bytes: &'a [u8],
    header: &'a Header,
    kind: Kind,
}

impl<'a> Component<'a> {
    /// Verify that `bytes` holds an exact-size FSP component of `kind` rebased
    /// to `expected_base`.
    pub fn verify_in_place(
        bytes: &'a [u8],
        kind: Kind,
        expected_base: u32,
    ) -> Result<Self, ImageError> {
        let comp = Self::parse(bytes)?;
        if comp.kind() != kind || comp.bytes().len() != bytes.len() {
            return Err(ImageError::OutOfBounds);
        }
        if comp.base() != expected_base {
            return Err(ImageError::WrongAddress {
                expected: expected_base,
            });
        }
        Ok(comp)
    }

    pub fn parse(bytes: &'a [u8]) -> Result<Self, ImageError> {
        let (header, _) = bytes
            .get(HEADER_OFFSET..)
            .and_then(|rest| Header::ref_from_prefix(rest).ok())
            .filter(|(header, _)| header.signature == *b"FSPH")
            .ok_or(ImageError::NoHeader)?;
        let component_attr = LocalRegisterCopy::<u16, ComponentAttribute::Register>::new(
            header.component_attribute.get(),
        );
        let kind = match component_attr.read_as_enum(ComponentAttribute::KIND) {
            Some(ComponentAttribute::KIND::Value::TempRam) => Kind::TempRam,
            Some(ComponentAttribute::KIND::Value::Memory) => Kind::Memory,
            Some(ComponentAttribute::KIND::Value::Silicon) => Kind::Silicon,
            None => {
                return Err(ImageError::UnknownKind(
                    component_attr.read(ComponentAttribute::KIND) as u8,
                ));
            }
        };
        let image_attr =
            LocalRegisterCopy::<u16, ImageAttribute::Register>::new(header.image_attribute.get());
        if header.revision >= 7 && image_attr.is_set(ImageAttribute::SIXTY_FOUR_BIT) {
            return Err(ImageError::SixtyFourBit);
        }
        let bytes = usize::try_from(header.image_size.get())
            .ok()
            .filter(|size| *size >= HEADER_OFFSET + size_of::<Header>())
            .and_then(|size| bytes.get(..size))
            .ok_or(ImageError::OutOfBounds)?;
        let this = Self {
            bytes,
            header,
            kind,
        };
        let length = usize::try_from(header.length.get()).unwrap_or(usize::MAX);
        if length < size_of::<Header>() || length > this.bytes.len() - HEADER_OFFSET {
            return Err(ImageError::OutOfBounds);
        }
        this.range(header.config_offset, header.config_size)
            .ok_or(ImageError::OutOfBounds)?;
        Ok(this)
    }

    fn range(&self, offset: U32, size: U32) -> Option<&'a [u8]> {
        let start = usize::try_from(offset.get()).ok()?;
        let end = start.checked_add(usize::try_from(size.get()).ok()?)?;
        self.bytes.get(start..end)
    }

    #[must_use]
    pub fn kind(&self) -> Kind {
        self.kind
    }

    #[must_use]
    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    #[must_use]
    pub fn base(&self) -> u32 {
        self.header.image_base.get()
    }

    #[must_use]
    pub fn identity(&self) -> Identity {
        let tail = HEADER_OFFSET + size_of::<Header>();
        let extended = (self.header.length.get() as usize
            >= size_of::<Header>() + size_of::<HeaderTail>())
        .then(|| HeaderTail::ref_from_prefix(self.bytes.get(tail..)?).ok())
        .flatten();
        Identity {
            image_id: self.header.image_id,
            image_revision: self.header.image_revision.get(),
            extended_image_revision: extended
                .map_or(0, |(tail, _)| tail.extended_image_revision.get()),
        }
    }

    /// A copy of the default configuration (UPD), if the component is of the
    /// build `expected`, for which its layout was generated.
    pub fn defaults<const N: usize>(&self, expected: Identity) -> Result<[u8; N], ImageError> {
        let found = self.identity();
        if found != expected {
            return Err(ImageError::WrongBuild(found));
        }
        self.range(self.header.config_offset, self.header.config_size)
            .and_then(|config| config.try_into().ok())
            .ok_or(ImageError::OutOfBounds)
    }
}

impl Component<'_> {
    pub fn entry_point(&self) -> Result<u32, ImageError> {
        self.address(match self.kind {
            Kind::TempRam => self.header.temp_ram_init,
            Kind::Memory => self.header.memory_init,
            Kind::Silicon => self.header.silicon_init,
        })
    }

    pub fn notify_phase(&self) -> Result<u32, ImageError> {
        if self.kind != Kind::Silicon {
            return Err(ImageError::NoEntry);
        }
        self.address(self.header.notify_phase)
    }

    fn address(&self, offset: U32) -> Result<u32, ImageError> {
        let offset = offset.get();
        if offset == 0 {
            return Err(ImageError::NoEntry);
        }
        if offset >= self.header.image_size.get() {
            return Err(ImageError::OutOfBounds);
        }
        self.base()
            .checked_add(offset)
            .ok_or(ImageError::OutOfBounds)
    }
}

pub fn components(image: &[u8]) -> impl Iterator<Item = (usize, Component<'_>)> {
    let mut offset = 0;
    core::iter::from_fn(move || {
        while let Some(rest) = image.get(offset..) {
            let start = offset;
            match Component::parse(rest) {
                Ok(component) => {
                    let step = component.bytes.len().next_multiple_of(PAGE);
                    offset = offset.checked_add(step)?;
                    return Some((start, component));
                }
                Err(_) => offset = offset.checked_add(PAGE)?,
            }
        }
        None
    })
}
