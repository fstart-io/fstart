// SPDX-License-Identifier: MIT OR Apache-2.0
//! Ordinary DRAM locality for Brh (1P and 2P), not CCX-as-NUMA or CXL.
use crate::rs::numa::{Error, Numa, checked_domains_count};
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

pub(super) const fn ios_domain_for(nps: Nps, socket: u8, ios: u8) -> Option<u32> {
    if ios >= 8 {
        return None;
    }
    match nps {
        Nps::Nps0 => Some(0),
        _ => {
            let Some(local) = ios_domain(nps, ios) else {
                return None;
            };
            let Some(per_socket) = nps.domains_per_socket() else {
                return None;
            };
            Some(socket as u32 * per_socket as u32 + local)
        }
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

#[cfg(test)]
pub(super) fn domains(
    nps: Nps,
    dram: &[(u64, u64, u16)],
    regions: &[Region],
    ccds: &[u8],
) -> Result<Numa, Error> {
    let dram: alloc::vec::Vec<_> = dram.iter().map(|&(b, e, m)| (b, e, 0u8, m)).collect();
    let ccds: alloc::vec::Vec<_> = ccds.iter().map(|&c| (0u8, c)).collect();
    domains_multi(nps, 1, &dram, regions, &ccds)
}

pub(super) fn domains_multi(
    nps: Nps,
    sockets: u8,
    dram: &[(u64, u64, u8, u16)],
    regions: &[Region],
    ccds: &[(u8, u8)],
) -> Result<Numa, Error> {
    let total_domains: usize = match nps {
        Nps::Nps0 if sockets > 1 => 1,
        Nps::Nps0 => return Err(Error::Topology),
        _ => usize::from(sockets) * usize::from(nps.domains_per_socket().ok_or(Error::Topology)?),
    };
    let count = u32::from(nps.domains_per_socket().unwrap_or(1));
    let resolve = |socket: u8, mask: u16| {
        if nps == Nps::Nps0 {
            return Ok(0);
        }
        if socket >= sockets || mask == 0 {
            return Err(Error::Topology);
        }
        let channels = 12 / count;
        let width = (1 << channels) - 1;
        let local = (0..count)
            .find(|&d| mask & !(width << (d * channels)) == 0)
            .ok_or(Error::Topology)?;
        Ok(u32::from(socket) * count + local)
    };
    checked_domains_count(
        nps,
        total_domains,
        dram.iter()
            .map(|&(base, end, socket, cs)| Ok((base, end, resolve(socket, cs)?))),
        regions,
        ccds.iter().map(|&(socket, ccd)| {
            if socket >= sockets {
                return Err(Error::Topology);
            }
            if nps == Nps::Nps0 {
                return Ok(0);
            }
            let local = ccd_domain(nps, ccd).ok_or(Error::Topology)?;
            Ok(u32::from(socket) * count + local)
        }),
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
        assert_eq!(ios_domain_for(Nps::Nps4, 1, 7), Some(6));
        assert_eq!(ios_domain_for(Nps::Nps0, 1, 7), Some(0));
        let dram_2p = [
            (0x1000, 0x3000, 0u8, 0xfffu16),
            (0x3000, 0x5000, 1u8, 0xfffu16),
        ];
        let numa_2p = domains_multi(Nps::Nps1, 2, &dram_2p, &ram, &[(0, 0), (1, 0)]).unwrap();
        assert_eq!(numa_2p.domains, 2);
        assert_eq!(numa_2p.cpus, [0, 1]);
        dram[3].2 |= 1;
        assert_eq!(
            domains(Nps::Nps4, &dram, &ram, &[12, 13, 14, 15]),
            Err(Error::Topology)
        );
    }
}
