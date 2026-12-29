//! JEDEC SPD inventory, independent of the EEPROM transport and CPU vendor.
//!
//! Decodes module facts only, not memory-controller training parameters.
//! Callers supply the controller's configured rate separately and must not
//! confuse the SPD's rated maximum with the rate actually programmed.
#![no_std]

pub mod ddr3;
pub mod ddr4;
pub mod ddr5;

use fstart_core::memory_info::MemoryDevice;

/// Errors from decoding JEDEC SPD inventory across DDR3, DDR4, and DDR5.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpdError {
    TooShort,
    UnsupportedType(u8),
    Header,
    Revision,
    Crc,
    ModuleType,
    Organization,
    Timebase,
    Clock,
}

/// Decode JEDEC SPD inventory (DDR3, DDR4, or DDR5), dispatching on SPD byte 2.
///
/// Callers supply `configured_mts` separately from the memory controller;
/// zero means unknown, never the SPD rated maximum.
pub fn inventory(
    spd: &[u8],
    configured_mts: u16,
    channel: u8,
    slot: u8,
) -> Result<MemoryDevice, SpdError> {
    let &mem_type = spd.get(2).ok_or(SpdError::TooShort)?;
    match mem_type {
        ddr3::DDR3 => ddr3::inventory(spd, configured_mts, channel, slot),
        ddr4::DDR4 => ddr4::inventory(spd, configured_mts, channel, slot),
        ddr5::DDR5 => ddr5::inventory(spd, configured_mts, channel, slot),
        other => Err(SpdError::UnsupportedType(other)),
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChipWidth {
    X4 = 0,
    X8 = 1,
    X16 = 2,
    X32 = 3,
}

impl ChipWidth {
    #[must_use]
    pub const fn bits(self) -> u8 {
        match self {
            Self::X4 => 4,
            Self::X8 => 8,
            Self::X16 => 16,
            Self::X32 => 32,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChipCapacity {
    Cap256M = 0,
    Cap512M = 1,
    Cap1G = 2,
    Cap2G = 3,
    Cap4G = 4,
    Cap8G = 5,
    Cap16G = 6,
}

/// The SPD CRC: CRC-16/XMODEM (polynomial 0x1021, initial value 0), as
/// JEDEC defines it for the base and module-specific blocks of DDR3, DDR4
/// and DDR5 SPD. The result is stored little-endian after the block.
pub fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0u16, |crc, byte| {
        (0..8).fold(crc ^ (u16::from(*byte) << 8), |crc, _| {
            if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc16_check_value() {
        assert_eq!(super::crc16(b"123456789"), 0x31c3);
    }

    #[test]
    fn inventory_dispatches_real_ddr3_and_ddr5_dumps() {
        let ddr3 = include_bytes!("../../../boards/google/slippy/spd/Micron_4KTF25664HZ.spd");
        let dev3 = inventory(ddr3, 1600, 0, 1).unwrap();
        assert_eq!(dev3.memory_type, fstart_core::memory_info::MEMORY_TYPE_DDR3);
        assert_eq!(dev3.size_mib.get(), 2048);
        assert_eq!(dev3.configured_mts.get(), 1600);
        assert_eq!((dev3.channel, dev3.slot), (0, 1));

        let ddr5 = include_bytes!("../testdata/mtc4c10163s1sc48bax.spd");
        let dev5 = inventory(ddr5, 4800, 1, 0).unwrap();
        assert_eq!(dev5.memory_type, fstart_core::memory_info::MEMORY_TYPE_DDR5);
        assert_eq!(dev5.size_mib.get(), 8192);
        assert_eq!(dev5.configured_mts.get(), 4800);

        assert_eq!(
            inventory(&ddr3[..2], 0, 0, 0).unwrap_err(),
            SpdError::TooShort
        );
        let mut bad_type = *ddr3;
        bad_type[2] = 0xff;
        assert_eq!(
            inventory(&bad_type, 0, 0, 0).unwrap_err(),
            SpdError::UnsupportedType(0xff)
        );
    }
}
