//! PCI expansion ROM images (PCI Firmware Specification): the header an
//! image starts with and the PCI data structure it points to. A reader of
//! bytes, for the firmware that runs a ROM and the host tools that look
//! for one in a flash image; it reads no device.

use zerocopy::{FromBytes, Immutable, KnownLayout, Unaligned, little_endian::U16};

/// The two bytes an expansion ROM image starts with.
pub const SIGNATURE: [u8; 2] = [0x55, 0xaa];

/// The unit of an image's size.
const BLOCK: usize = 512;

/// The header of an expansion ROM image, 0x1a bytes.
#[repr(C)]
#[derive(FromBytes, KnownLayout, Immutable, Unaligned)]
struct RomHeader {
    /// 0x00: [`SIGNATURE`].
    signature: [u8; 2],
    /// 0x02: the size of an x86 image in [`BLOCK`]s. Its initialization
    /// code may change it.
    blocks: u8,
    /// 0x03: the x86 image's entry point and what its code keeps here.
    _code: [u8; 21],
    /// 0x18: where in the image its [`Pcir`] is.
    pcir: U16,
}

/// The PCI data structure of an image: the 0x18 bytes every revision of
/// it has. Only what the readers here use is named.
#[repr(C)]
#[derive(FromBytes, KnownLayout, Immutable, Unaligned)]
struct Pcir {
    /// 0x00: [`Self::SIGNATURE`].
    signature: [u8; 4],
    /// 0x04: the device the image is for.
    vendor: U16,
    /// 0x06
    device: U16,
    /// 0x08: the vital product data pointer of revision 0, the device list
    /// pointer of revision 3.
    _pointer: U16,
    /// 0x0a: the structure's length and revision, the class code, the
    /// image's size in blocks and its code revision.
    _description: [u8; 10],
    /// 0x14: [`Self::X86`] for a legacy x86 image.
    code_type: u8,
    /// 0x15: the last-image indicator, then two bytes that are reserved in
    /// revision 0 and the run-time size in revision 3.
    _tail: [u8; 3],
}

const _: () = {
    assert!(size_of::<RomHeader>() == 0x1a);
    assert!(size_of::<Pcir>() == 0x18);
};

impl RomHeader {
    /// The size the header gives its x86 image, `None` if it is not the
    /// header of one.
    fn x86_size(&self) -> Option<usize> {
        (self.signature == SIGNATURE && self.blocks != 0).then(|| usize::from(self.blocks) * BLOCK)
    }
}

impl Pcir {
    const SIGNATURE: [u8; 4] = *b"PCIR";
    /// The code type of an image for the PC-AT compatible BIOS.
    const X86: u8 = 0;
}

/// The size the header of the x86 image `rom` starts with gives it, `None`
/// if `rom` does not start with one. `rom` may be shorter than that, and
/// the image is not checked: its initialization code may have rewritten it.
pub fn x86_size(rom: &[u8]) -> Option<usize> {
    RomHeader::ref_from_prefix(rom).ok()?.0.x86_size()
}

/// A legacy x86 image: as large as its header says, with a PCI data
/// structure for the PC-AT compatible BIOS behind the header, and bytes
/// that sum to zero.
#[derive(Clone, Copy)]
pub struct X86Image<'a> {
    bytes: &'a [u8],
    pcir: &'a Pcir,
}

impl<'a> X86Image<'a> {
    /// The image `rom` starts with, `None` if it does not start with one.
    pub fn parse(rom: &'a [u8]) -> Option<Self> {
        let (header, _) = RomHeader::ref_from_prefix(rom).ok()?;
        let bytes = rom.get(..header.x86_size()?)?;
        let pcir = bytes.get(usize::from(header.pcir.get())..)?;
        let (pcir, _) = Pcir::ref_from_prefix(pcir).ok()?;
        (pcir.signature == Pcir::SIGNATURE
            && pcir.code_type == Pcir::X86
            && bytes.iter().fold(0u8, |sum, &b| sum.wrapping_add(b)) == 0)
            .then_some(Self { bytes, pcir })
    }

    /// The image.
    pub const fn bytes(self) -> &'a [u8] {
        self.bytes
    }

    /// Whether the image is for the device `vendor:device`.
    pub fn is_for(self, vendor: u16, device: u16) -> bool {
        self.pcir.vendor.get() == vendor && self.pcir.device.get() == device
    }
}
