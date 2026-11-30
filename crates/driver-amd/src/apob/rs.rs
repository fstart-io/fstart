// SPDX-License-Identifier: MIT OR Apache-2.0
//! The RS (Genoa, Siena) APOB records that differ from Milan's. The
//! container, the 9/9 memory map and the 9/13h NPS are Milan's: an RS APOB
//! is read as [`super::Variant::Gn`]'s (version 5 and later; a hole type
//! Milan does not define, such as RS's 11, 14 and 15, stays reserved).
//!
//! - [`core_map`]: 3/3 with twelve CCD slots of two complexes of eight
//!   cores. The AP release addresses a thread by its logical slots (the
//!   record positions) on its physical CCD, so both are kept.
//! - [`memory`]: Genoa's 1/17h DDR5 SPD copies and 8/8 DIMM positions.
//!
//! Recovered from the S8040's ApobRsPei and its memory consumers; the
//! S8040 and the Onyx boot with them.
use super::{Apob, ApobError, topology};

pub use super::ddr5 as memory;

/// The 9/9 hole of the PSP's ACPI EINJ command buffer (openSIL
/// `ReservedRasEinj`, `xUSL/Include/ApobCmn.h:429`; [`crate::psp::einj`]).
pub const HOLE_RAS_EINJ: u32 = 15;

/// CCD slots of the 3/3 record.
pub const CCDS: usize = 12;
const CCXS: usize = 2;
const CORES: usize = 8;

pub type CoreMap = topology::CoreMap<CCDS, CCXS, CORES>;
pub type Ccd = topology::Ccd<CCXS, CORES>;
pub type Ccx = topology::Ccx<CORES>;
pub use topology::Core;

pub fn core_map(apob: &Apob<'_>, socket: u8) -> Result<CoreMap, ApobError> {
    CoreMap::read(apob, socket, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apob::build::Builder;
    use crate::psp::Variant;

    fn topology() -> std::vec::Vec<u8> {
        let mut out = vec![0xff; CCDS * 0x33];
        // Sparse logical slots, physical IDs that differ from them.
        for (slot, physical) in [(0, 0), (1, 3), (8, 8), (11, 11)] {
            let start = slot * 0x33;
            out[start] = physical;
            for x in 0..2 {
                let complex = start + 1 + x * 0x19;
                out[complex] = x as u8;
                for core in 0..8 {
                    let offset = complex + 1 + core * 3;
                    out[offset..offset + 3].copy_from_slice(&[core as u8, 1, 1]);
                }
            }
        }
        out
    }

    #[test]
    fn twelve_slots_keep_logical_and_physical_ids() {
        let bytes = Builder::new(0x21).entry(3, 3, 0, &topology()).build();
        let apob = Apob::new(&bytes, Variant::Gn).unwrap();
        let map = core_map(&apob, 0).unwrap();
        assert_eq!(map.threads(), 128);
        assert_eq!(
            map.ccds
                .iter()
                .map(|d| (d.logical, d.id))
                .collect::<std::vec::Vec<_>>(),
            [(0, 0), (1, 3), (8, 8), (11, 11)]
        );
        assert_eq!(map.ccds[1].ccxs[1].cores[7].logical, 7);
        assert!(core_map(&apob, 1).is_err());
        let short = Builder::new(0x21)
            .entry(3, 3, 0, &topology()[..8 * 0x33])
            .build();
        assert!(core_map(&Apob::new(&short, Variant::Gn).unwrap(), 0).is_err());
    }

    #[test]
    fn dense_launch_covers_two_ccxs_on_eight_ccds() {
        let mut body = vec![0xff; CCDS * 0x33];
        for ccd in 0..8 {
            let start = ccd * 0x33;
            body[start] = ccd as u8;
            for ccx in 0..2 {
                let complex = start + 1 + ccx * 0x19;
                body[complex] = ccx as u8;
                for core in 0..8 {
                    let offset = complex + 1 + core * 3;
                    body[offset..offset + 3].copy_from_slice(&[core as u8, 1, 1]);
                }
            }
        }
        let bytes = Builder::new(0x21).entry(3, 3, 0, &body).build();
        let map = core_map(&Apob::new(&bytes, Variant::Gn).unwrap(), 0).unwrap();
        assert_eq!(map.threads(), 256);
        use crate::ccx::rs::{Launch, LaunchError, launch_order};
        let slots = launch_order::<255>(&map).unwrap();
        assert_eq!(slots.first(), Some(&Launch { ccd: 0, bit: 1 }));
        assert_eq!(slots.last(), Some(&Launch { ccd: 7, bit: 31 }));
        assert_eq!(launch_order::<191>(&map), Err(LaunchError::Capacity));
    }

    #[test]
    fn rejects_duplicate_and_out_of_range_ids() {
        for (offset, value) in [(0x33, 0), (0, 12), (1, 2), (2, 8)] {
            let mut body = topology();
            body[offset] = value;
            let bytes = Builder::new(5).entry(3, 3, 0, &body).build();
            assert!(core_map(&Apob::new(&bytes, Variant::Gn).unwrap(), 0).is_err());
        }
    }

    #[test]
    fn the_milan_rules_read_the_rs_memory_map() {
        use crate::apob::build::Body;
        use crate::apob::sysmap::{self, RegionKind};
        // The S8040's 9/9: MMIO below 4 GiB and RS hole types 11, 15, 14, 2.
        let holes: std::vec::Vec<u8> = [
            (0xb000_0000u64, 0x5000_0000u64, 1u64),
            (0x60_4d8c_0000, 0x104_0000, 11),
            (0x60_4e90_0000, 0x10_0000, 15),
            (0x60_4ea0_0000, 0x20_0000, 14),
            (0x60_4ec0_0000, 0x140_0000, 2),
        ]
        .iter()
        .flat_map(|&(b, s, t)| [b.to_le_bytes(), s.to_le_bytes(), t.to_le_bytes()].concat())
        .collect();
        let body = Body::default()
            .at(0x30, &0x60_5000_0000u64.to_le_bytes())
            .at(0x38, &5u32.to_le_bytes())
            .at(0x40, &holes)
            .len(0x40 + 49 * 0x18);
        let bytes = Builder::new(0x18).entry(9, 9, 0, &body.0).build();
        let apob = Apob::new(&bytes, Variant::Gn).unwrap();
        let memory = sysmap::system_memory_map(&apob).unwrap();
        let regions = sysmap::memory_map(Variant::Gn, memory.top, memory.holes()).unwrap();
        let ram: u64 = regions
            .iter()
            .filter(|r| r.kind.is_ram())
            .map(|r| r.size)
            .sum();
        assert_eq!(ram, 0x60_4d8c_0000 - 0x5000_0000);
        assert!(regions.iter().all(|r| r.kind.is_ram()
            || matches!(
                r.kind,
                RegionKind::Mmio | RegionKind::Reserved(2) | RegionKind::Unknown(11 | 14 | 15)
            )));
    }
}
