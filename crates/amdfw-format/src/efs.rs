// SPDX-License-Identifier: MIT OR Apache-2.0
//! AMD #55758 EFS wire layout and directory selection. No silicon driver
//! or host packing dependencies; board layout is supplied by the caller.
use zerocopy::little_endian::{U16, U32};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};
pub const SIGNATURE: u32 = 0x55aa_55aa;
pub const WINDOW: u32 = 16 << 20;
pub const PROBES: [u32; 6] = [0xfa0000, 0xf20000, 0xe20000, 0xc20000, 0x820000, 0x20000];
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum BiosDirectorySlot {
    Family17hModel00,
    Family17hModel10,
    Family17hModel30,
    Family19h,
}
pub type Pointer = U32;
#[derive(Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
pub struct Efs {
    pub signature: U32,
    pub imc: Pointer,
    pub gec: Pointer,
    pub xhci: Pointer,
    pub psp_directory: Pointer,
    pub new_psp_directory: Pointer,
    pub bios0: Pointer,
    pub bios1: Pointer,
    pub bios2: Pointer,
    pub generation: U32,
    pub bios3: Pointer,
    pub psp_backup_directory: Pointer,
    pub promontory: Pointer,
    pub lp_promontory: Pointer,
    pub promontory19: Pointer,
    pub reserved_3c: U32,
    pub spi_read_mode_f15_60: u8,
    pub spi_speed_f15_60: u8,
    pub reserved_42: u8,
    pub spi_read_mode: u8,
    pub spi_speed: u8,
    pub qpr_dummy_cycle: u8,
    pub reserved_46: u8,
    pub spi_read_mode_f17_30: u8,
    pub spi_speed_f17_30: u8,
    pub micron_detect_f17_30: u8,
    pub reserved_4a: [u8; 2],
    pub vendor_id: U16,
    pub board_id: U16,
    /// The eSPI controllers' configuration the PSP applies before x86
    /// runs (server SoCs): [`Espi`].
    pub espi: Espi,
    pub rest: [u8; 0xc],
}
const _: () = assert!(size_of::<Efs>() == 0x60);

/// The EFS's eSPI configuration bytes (+0x50), erased if unused.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned,
)]
#[repr(C)]
pub struct Espi {
    pub espi0_config0: u8,
    pub espi1_config0: u8,
    pub espi0_config1: u8,
    pub espi1_config1: u8,
}
const _: () = assert!(core::mem::offset_of!(Efs, espi) == 0x50);
impl Efs {
    pub fn erased() -> Self {
        let mut raw = Self::read_from_bytes(&[0xff; size_of::<Self>()]).unwrap();
        raw.signature.set(SIGNATURE);
        raw
    }
    pub fn bios_directory_mut(&mut self, slot: BiosDirectorySlot) -> &mut Pointer {
        match slot {
            BiosDirectorySlot::Family17hModel00 => &mut self.bios0,
            BiosDirectorySlot::Family17hModel10 => &mut self.bios1,
            BiosDirectorySlot::Family17hModel30 => &mut self.bios2,
            BiosDirectorySlot::Family19h => &mut self.bios3,
        }
    }
    pub fn bios_directory(&self, slot: BiosDirectorySlot) -> Option<u64> {
        let value = match slot {
            BiosDirectorySlot::Family17hModel00 => self.bios0,
            BiosDirectorySlot::Family17hModel10 => self.bios1,
            BiosDirectorySlot::Family17hModel30 => self.bios2,
            BiosDirectorySlot::Family19h => self.bios3,
        }
        .get();
        (!matches!(value, 0 | u32::MAX)).then_some(u64::from(value))
    }
    pub fn set_spi(&mut self, slot: BiosDirectorySlot, mode: u8, speed: u8) {
        match slot {
            BiosDirectorySlot::Family17hModel00 | BiosDirectorySlot::Family17hModel10 => {
                self.spi_read_mode = mode;
                self.spi_speed = speed;
            }
            BiosDirectorySlot::Family17hModel30 => {
                self.spi_read_mode_f17_30 = mode;
                self.spi_speed_f17_30 = speed;
            }
            BiosDirectorySlot::Family19h => {
                // Family 19h/1Ah SP5 platforms (Milan, Siena, Genoa, Turin)
                // read the Family 15h 60h-6Fh mode/speed bytes as well as the
                // Family 17h 00h-2Fh read-mode and 30h-3Fh mode/speed bytes.
                self.spi_read_mode_f15_60 = mode;
                self.spi_speed_f15_60 = speed;
                self.spi_read_mode = mode;
                self.spi_read_mode_f17_30 = mode;
                self.spi_speed_f17_30 = speed;
            }
        }
    }
}
