// SPDX-License-Identifier: MIT OR Apache-2.0
//! Breithorn's APOB group/type 3/3: 16 CCD slots, one complex per CCD,
//! 16 cores per complex, two thread flags per core. The 0x320-byte body
//! (0x350 including the record header) is from the S4056 V241 ApobBrhPei
//! accessors and agrees with the public Turin openSIL APOB layout.
use super::{Apob, ApobError, group, sysmap, topology};
use zerocopy::little_endian::U32;

/// Physical IOS ordinals (DF instance minus 0x28) in the PSP's assigned
/// order for socket 0. V241 AmdSocSp5BrhPei 0x75d3a361, record 9/2ch.
pub fn ios_order<'a>(apob: &Apob<'a>) -> Result<&'a [u8], ApobError> {
    ios_order_socket(apob, 0)
}

/// Physical IOS ordinals (DF instance minus 0x28) in the PSP's assigned
/// order for `socket`, record 9/2ch, instance `socket << 8`.
pub fn ios_order_socket<'a>(apob: &Apob<'a>, socket: u8) -> Result<&'a [u8], ApobError> {
    const KIND: u32 = 0x2c;
    let entry = apob.find(group::FABRIC, KIND, u32::from(socket) << 8)?;
    let count = entry.at::<U32>(0x30)?.get();
    let bad = |value| ApobError::Value {
        group: group::FABRIC,
        kind: KIND,
        value,
    };
    if count == 0 || count > 8 {
        return Err(bad(count));
    }
    let order = entry.slice::<u8>(0x38, count as usize)?;
    let mut seen = 0u8;
    for &ordinal in order {
        let bit = 1u8
            .checked_shl(ordinal.into())
            .ok_or_else(|| bad(ordinal.into()))?;
        if seen & bit != 0 {
            return Err(bad(ordinal.into()));
        }
        seen |= bit;
    }
    Ok(order)
}

/// The 9/9 header and hole layout are shared; Brh permits up to 51 holes.
/// Do not interpret their types with the Milan/Rs policy. In particular,
/// type 3 is reserved DRAM on Brh, not an available PCI window.
pub fn system_memory_map<'a>(apob: &Apob<'a>) -> Result<sysmap::SystemMemoryMap<'a>, ApobError> {
    sysmap::system_memory_map_with_limit(apob, 51)
}

const MAX_HOLES: usize = 51;
pub const MAX_REGIONS: usize = 2 * (2 * MAX_HOLES + 1) + 1;

/// Convert Brh's holes without treating the type-3 remap as a PCI window.
/// Reserve the 64 KiB tail after an MMIO hole ending at 4 GiB, as V241 does.
pub fn memory_regions(
    map: &sysmap::SystemMemoryMap<'_>,
) -> Result<heapless::Vec<sysmap::Region, MAX_REGIONS>, sysmap::MapError> {
    use sysmap::HoleClass;
    sysmap::memory_map_with::<MAX_HOLES, { 2 * MAX_HOLES + 1 }, MAX_REGIONS>(
        map.top,
        map.holes(),
        |kind| match kind {
            0 => HoleClass::Uma,
            1 => HoleClass::Mmio,
            2 | 3 => HoleClass::Reserved,
            _ => HoleClass::Unknown,
        },
        true,
    )
}

/// Physical DIMM inventory from Brh's cached DDR5 SPD and DMI positions.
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
    use super::ddr5::{inventory_from, read_brh};
    let memory = read_brh(apob)?;
    Ok((inventory_from(&memory)?, memory.ecc_capable))
}

pub type CoreMap = topology::CoreMap<16, 1, 16>;

pub fn core_map(apob: &Apob<'_>, socket: u8) -> Result<CoreMap, ApobError> {
    CoreMap::read(apob, socket, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{apob::build::Builder, psp::Variant};

    #[test]
    fn the_brh_hole_record_uses_its_own_capacity_and_keeps_raw_types() {
        let mut body = vec![0; 0x10 + 51 * 0x18];
        body[..8].copy_from_slice(&(1u64 << 41).to_le_bytes());
        body[8..12].copy_from_slice(&51u32.to_le_bytes());
        body[0x10..0x18].copy_from_slice(&sysmap::HT_HOLE_BASE.to_le_bytes());
        body[0x18..0x20].copy_from_slice(&(12u64 << 30).to_le_bytes());
        body[0x20..0x24].copy_from_slice(&3u32.to_le_bytes());
        let bytes = Builder::new(5).entry(9, 9, 0, &body).build();
        let apob = Apob::new(&bytes, Variant::Gn).unwrap();
        let map = system_memory_map(&apob).unwrap();
        assert_eq!(map.holes().count(), 51);
        assert_eq!(map.holes().next().unwrap().kind, 3);
        assert!(sysmap::system_memory_map(&apob).is_err());
        body[8..12].copy_from_slice(&52u32.to_le_bytes());
        let bytes = Builder::new(5).entry(9, 9, 0, &body).build();
        assert!(system_memory_map(&Apob::new(&bytes, Variant::Gn).unwrap()).is_err());
    }

    #[test]
    fn ios_order_retains_sparse_ordinals_but_rejects_invalid_records() {
        let decode = |count: u32, order: &[u8]| {
            let mut body = count.to_le_bytes().to_vec();
            body.extend_from_slice(&[0; 4]);
            body.extend_from_slice(order);
            let bytes = Builder::new(5).entry(9, 0x2c, 0, &body).build();
            ios_order(&Apob::new(&bytes, Variant::Gn).unwrap()).map(<[u8]>::to_vec)
        };
        assert_eq!(decode(3, &[4, 7, 0]).unwrap(), [4, 7, 0]);
        for (count, order) in [
            (3, &[4, 0][..]),
            (2, &[4, 4]),
            (1, &[8]),
            (9, &[0; 9]),
            (0, &[]),
        ] {
            assert!(decode(count, order).is_err());
        }
    }
}
