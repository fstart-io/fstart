// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Phoenix die's (Phoenix, Phoenix2, Hawk Point) 3/3 record: the CCD
//! logical-to-physical map of one CCD (`MAX_CCDS_PER_DIE = 1`), one complex,
//! eight cores (openSIL `ApobInitPhx.c::ConvertSocCcdLogToPhysMap`).
//! The AP release addresses a thread by its logical complex and core
//! ([`crate::ccx::phx::launch_order`]).
use super::{Apob, ApobError, topology};

pub type CoreMap = topology::CoreMap<1, 1, 8>;

/// Logical numbers must be dense: they are the thread-enable bits.
pub fn core_map(apob: &Apob<'_>) -> Result<CoreMap, ApobError> {
    CoreMap::read(apob, 0, true)
}

/// Physical DIMM inventory from Phoenix's cached DDR5 SPD (`1/17`) and DMI
/// (`8/8`) APOB records.
#[cfg(feature = "smbios")]
pub fn dimms(
    apob: &Apob<'_>,
) -> Result<
    (
        heapless::Vec<super::smbios::Dimm, { super::ddr5::MAX_POSITIONS }>,
        bool,
    ),
    ApobError,
> {
    use super::ddr5::{inventory_from, read_all};
    let memory = read_all(apob)?;
    Ok((inventory_from(&memory)?, memory.ecc_capable))
}

#[cfg(all(test, feature = "smbios"))]
mod tests {
    use super::*;
    use crate::{apob::build::Builder, psp::Variant};

    /// Minimal valid DDR5 SO-DIMM SPD (16 GiB, 1 rank, x8, 16 Gb die, 5600 MT/s).
    fn sample_ddr5_spd() -> [u8; 1024] {
        let mut spd = [0u8; 1024];
        spd[0] = 0x30; // 1024 bytes total
        spd[1] = 0x10; // SPD revision 1.0
        spd[2] = 0x12; // DDR5
        spd[3] = 0x03; // SO-DIMM
        spd[4] = 0x04; // 16 Gb per die, single die package
        spd[6] = 0x20; // x8 I/O width
        spd[20] = 0x65; // tCKAVGmin = 357 ps (5600 MT/s)
        spd[21] = 0x01;
        spd[192] = 0x10; // Module revision 1.0
        spd[234] = 0x00; // 1 rank per channel
        spd[235] = 0x22; // 2 subchannels per DIMM, 32-bit primary bus, no ECC
        let crc = fstart_driver_spd::crc16(&spd[..510]);
        spd[510..512].copy_from_slice(&crc.to_le_bytes());
        spd[512] = 0x80; // JEDEC continuation count 0
        spd[513] = 0x2c; // Micron
        spd[521..527].copy_from_slice(b"MTC8C1");
        spd
    }

    #[test]
    fn phoenix_two_channel_ddr5_dimms_decode_populated_and_empty_slots() {
        let mut spd = vec![0u8; 4 + 2 * 0x40c];
        spd[0] = 1; // 1 DIMM per channel
        spd[1] = 2; // 2 channels
        for ch in 0u8..2 {
            let base = 4 + usize::from(ch) * 0x40c;
            spd[base + 9] = ch;
        }
        // Populate channel 0 only; leave channel 1 empty.
        spd[4 + 1] = 1;
        spd[4 + 12..4 + 12 + 1024].copy_from_slice(&sample_ddr5_spd());

        let mut dmi = vec![0u8; 4 + 2 * 8];
        dmi[0] = 0x22; // DDR5, non-ECC
        dmi[1] = 2; // MaxPhysicalDimms
        dmi[2] = 2; // MaxLogicalDimms
        // Channel 0 present at 2800 MHz (5600 MT/s), 1100 mV
        dmi[4] = 0x80;
        dmi[4 + 4..4 + 6].copy_from_slice(&2800u16.to_le_bytes());
        dmi[4 + 6..4 + 8].copy_from_slice(&1100u16.to_le_bytes());
        // Channel 1 empty
        dmi[4 + 8] = 1 << 2;

        let blob = Builder::new(0x18)
            .entry(1, 17, 0, &spd)
            .entry(8, 8, 0, &dmi)
            .build();
        let apob = Apob::new(&blob, Variant::Gn).unwrap();
        let (list, ecc) = dimms(&apob).unwrap();
        assert!(!ecc);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].device.channel, 0);
        assert!(list[0].device.size_mib > 0);
        assert_eq!(list[0].device.configured_mts, 5600);
        assert_eq!(list[0].device.voltage_mv, 1100);
        assert_eq!(list[1].device.channel, 1);
        assert_eq!(list[1].device.size_mib, 0);
    }
}
