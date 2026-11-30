// SPDX-License-Identifier: MIT OR Apache-2.0
//! Ordinary DRAM locality for Brh, not CCX-as-NUMA or CXL.
use crate::rs::numa::{Error, Numa, checked_domains};
use fstart_driver_amd::apob::{nps::Nps, sysmap::Region};

pub(super) const fn ios_domain(nps: Nps, ios: u8) -> Option<u32> {
    if ios >= 8 {
        return None;
    }
    let quadrant = [0, 3, 0, 3, 1, 2, 1, 2][ios as usize];
    match nps {
        Nps::Nps1 => Some(0),
        Nps::Nps2 => Some(quadrant / 2),
        Nps::Nps4 => Some(quadrant),
        _ => None,
    }
}

fn ccd_domain(nps: Nps, ccd: u8) -> Option<u32> {
    if ccd >= 16 {
        return None;
    }
    let masks: &[u16] = match nps {
        Nps::Nps1 => &[0xffff],
        Nps::Nps2 => &[0x5555, 0xaaaa],
        Nps::Nps4 => &[0x1111, 0x4444, 0x8888, 0x2222],
        _ => return None,
    };
    masks
        .iter()
        .position(|&mask| mask & (1 << ccd) != 0)
        .map(|i| i as u32)
}

pub(super) fn domains(
    nps: Nps,
    dram: &[(u64, u64, u16)],
    regions: &[Region],
    ccds: &[u8],
) -> Result<Numa, Error> {
    let count = u32::from(nps.domains_per_socket().ok_or(Error::Topology)?);
    let resolve = |mask: u16| {
        let channels = 12 / count;
        let width = (1 << channels) - 1;
        if mask == 0 {
            return Err(Error::Topology);
        }
        (0..count)
            .find(|&d| mask & !(width << (d * channels)) == 0)
            .ok_or(Error::Topology)
    };
    checked_domains(
        nps,
        dram.iter()
            .map(|&(base, end, cs)| Ok((base, end, resolve(cs)?))),
        regions,
        ccds.iter()
            .map(|&ccd| ccd_domain(nps, ccd).ok_or(Error::Topology)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn domains_keep_sparse_ccds_and_reject_conflicting_decoders() {
        let ram = [Region {
            base: 0x1000,
            size: 0x4000,
            kind: fstart_driver_amd::apob::sysmap::RegionKind::Ram,
        }];
        let mut dram = [
            (0x1000, 0x2000, 1),
            (0x2000, 0x3000, 8),
            (0x3000, 0x4000, 0x40),
            (0x4000, 0x5000, 0x200),
        ];
        let numa = domains(Nps::Nps4, &dram, &ram, &[12, 13, 14, 15]).unwrap();
        assert_eq!(numa.cpus, [0, 3, 1, 2]);
        assert_eq!(numa.memory[3], (0x4000, 0x5000, 3));
        assert_eq!(ios_domain(Nps::Nps4, 7), Some(2));
        dram[3].2 |= 1;
        assert_eq!(
            domains(Nps::Nps4, &dram, &ram, &[12, 13, 14, 15]),
            Err(Error::Topology)
        );
    }
}
