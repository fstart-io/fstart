// SPDX-License-Identifier: MIT OR Apache-2.0
//! The HMAT as AMD's fabric DXE builds it for DRAM (`FabricWhAcpiHmatInstall`,
//! Dell AmdFabricWhDxe `0x9d30`, GIGABYTE `0x5e74`; 2P_COMPLETE §2.13): the
//! domains with CPUs are the initiators, the domains with DRAM (and, for
//! the SoC that adds them, CXL ones) the targets; from an initiator a
//! target's latency grows by the fabric's, more from the other socket, and
//! its bandwidth is capped by half the xGMI bandwidth across sockets. The
//! structures and their scaling are `fstart_acpi::hmat`'s.

extern crate alloc;

use alloc::vec::Vec;

use fstart_acpi::hmat::{DataType, LocalityInfo, MemoryDomain, MemoryHierarchy};

/// Read/write latency (ps) and bandwidth (MB/s) between an initiator and a
/// target domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Performance {
    pub read_latency: u64,
    pub write_latency: u64,
    pub read_bandwidth: u64,
    pub write_bandwidth: u64,
}

/// What the fabric adds to a DRAM target's latency from its own socket, ps
/// (both donors).
pub const LOCAL_LATENCY_PS: u64 = 110_000;
/// ... and from the other socket (`0x36EE8`).
pub const REMOTE_LATENCY_PS: u64 = 225_000;

/// The DRAM bandwidth of a domain, MB/s: three quarters of `channels`
/// channels of 8 bytes at `mts` MT/s, the slowest DIMM's rate of the
/// domain's channels (AmdFabricWhDxe `0xc060`/`0xc1f0`).
pub const fn dram_bandwidth(mts: u32, channels: u32) -> u64 {
    mts as u64 * channels as u64 * 8 * 3 / 4
}

/// Half the xGMI bandwidth, MB/s, of links running at `links` Mbps each
/// (`HalfxGMIBandwidth`, `0xc2f0`: 16 lanes, bits to bytes, halved).
pub fn half_xgmi(links: impl IntoIterator<Item = u32>) -> u64 {
    links.into_iter().map(u64::from).sum::<u64>() * 16 / 8 / 2
}

/// A target: a domain with memory on `socket`, its own latency (0 for
/// DRAM) and bandwidth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub domain: u32,
    pub socket: u8,
    pub perf: Performance,
}

/// A DRAM target of `domain` on `socket` with `channels` populated
/// channels whose slowest DIMM runs at `mts` MT/s.
pub const fn dram(domain: u32, socket: u8, mts: u32, channels: u32) -> Target {
    let bandwidth = dram_bandwidth(mts, channels);
    Target {
        domain,
        socket,
        perf: Performance {
            read_latency: 0,
            write_latency: 0,
            read_bandwidth: bandwidth,
            write_bandwidth: bandwidth,
        },
    }
}

/// What an initiator on `socket` sees of `target`: the fabric's latency
/// added, across sockets the bandwidth at most `half_xgmi` (when known).
pub fn seen(socket: u8, target: &Target, half_xgmi: Option<u64>) -> Performance {
    let (add, cap) = if socket == target.socket {
        (LOCAL_LATENCY_PS, u64::MAX)
    } else {
        (REMOTE_LATENCY_PS, half_xgmi.unwrap_or(u64::MAX))
    };
    let p = target.perf;
    Performance {
        read_latency: p.read_latency + add,
        write_latency: p.write_latency + add,
        read_bandwidth: p.read_bandwidth.min(cap),
        write_bandwidth: p.write_bandwidth.min(cap),
    }
}

/// The HMAT of `initiators` (`(domain, socket)` of the domains with CPUs)
/// and `targets`, or `None` without either.
pub fn hmat(
    initiators: &[(u32, u8)],
    targets: &[Target],
    half_xgmi: Option<u64>,
) -> Option<Vec<u8>> {
    if initiators.is_empty() || targets.is_empty() {
        return None;
    }
    let init_ids: Vec<u32> = initiators.iter().map(|i| i.0).collect();
    let target_ids: Vec<u32> = targets.iter().map(|t| t.domain).collect();
    let domains: Vec<MemoryDomain> = targets
        .iter()
        .map(|t| MemoryDomain {
            initiator: initiators
                .iter()
                .find(|&&(id, _)| id == t.domain)
                .map(|&(id, _)| id),
            memory: t.domain,
        })
        .collect();
    let scale = |values: &[u64]| -> (u64, Vec<u16>) {
        let max = values.iter().copied().max().unwrap_or(0);
        let unit = if max == 0 {
            1
        } else {
            let mut u = 1u64;
            while max / u > u64::from(u16::MAX - 1) {
                u = u.saturating_mul(10);
            }
            u
        };
        let entries = values
            .iter()
            .map(|&v| ((v + unit / 2) / unit).min(u64::from(u16::MAX - 1)) as u16)
            .collect();
        (unit, entries)
    };
    let mut rlat = Vec::with_capacity(initiators.len() * targets.len());
    let mut wlat = Vec::with_capacity(initiators.len() * targets.len());
    let mut rbw = Vec::with_capacity(initiators.len() * targets.len());
    let mut wbw = Vec::with_capacity(initiators.len() * targets.len());
    for &(_, socket) in initiators {
        for target in targets {
            let p = seen(socket, target, half_xgmi);
            rlat.push(p.read_latency);
            wlat.push(p.write_latency);
            rbw.push(p.read_bandwidth);
            wbw.push(p.write_bandwidth);
        }
    }
    let (rlat_u, rlat_e) = scale(&rlat);
    let (wlat_u, wlat_e) = scale(&wlat);
    let (rbw_u, rbw_e) = scale(&rbw);
    let (wbw_u, wbw_e) = scale(&wbw);
    let mut localities = Vec::with_capacity(4);
    if rlat == wlat {
        localities.push(LocalityInfo {
            hierarchy: MemoryHierarchy::Memory,
            data_type: DataType::AccessLatency,
            min_transfer_size: None,
            entry_base_unit: rlat_u,
            initiators: &init_ids,
            targets: &target_ids,
            entries: &rlat_e,
        });
    } else {
        localities.push(LocalityInfo {
            hierarchy: MemoryHierarchy::Memory,
            data_type: DataType::ReadLatency,
            min_transfer_size: None,
            entry_base_unit: rlat_u,
            initiators: &init_ids,
            targets: &target_ids,
            entries: &rlat_e,
        });
        localities.push(LocalityInfo {
            hierarchy: MemoryHierarchy::Memory,
            data_type: DataType::WriteLatency,
            min_transfer_size: None,
            entry_base_unit: wlat_u,
            initiators: &init_ids,
            targets: &target_ids,
            entries: &wlat_e,
        });
    }
    if rbw == wbw {
        localities.push(LocalityInfo {
            hierarchy: MemoryHierarchy::Memory,
            data_type: DataType::AccessBandwidth,
            min_transfer_size: None,
            entry_base_unit: rbw_u,
            initiators: &init_ids,
            targets: &target_ids,
            entries: &rbw_e,
        });
    } else {
        localities.push(LocalityInfo {
            hierarchy: MemoryHierarchy::Memory,
            data_type: DataType::ReadBandwidth,
            min_transfer_size: None,
            entry_base_unit: rbw_u,
            initiators: &init_ids,
            targets: &target_ids,
            entries: &rbw_e,
        });
        localities.push(LocalityInfo {
            hierarchy: MemoryHierarchy::Memory,
            data_type: DataType::WriteBandwidth,
            min_transfer_size: None,
            entry_base_unit: wbw_u,
            initiators: &init_ids,
            targets: &target_ids,
            entries: &wbw_e,
        });
    }
    fstart_acpi::hmat::build_hmat(&domains, &localities)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2P NPS1 DDR5-6400, 16 channels each, 4 xGMI links at 32 Gbps.
    #[test]
    fn two_sockets_of_dram() {
        let bw = dram_bandwidth(6400, 16);
        assert_eq!(bw, 614_400);
        let half = half_xgmi([32_000; 4]);
        assert_eq!(half, 128_000);
        let targets = [dram(0, 0, 6400, 16), dram(1, 1, 6400, 16)];
        let local = seen(0, &targets[0], Some(half));
        let remote = seen(0, &targets[1], Some(half));
        assert_eq!((local.read_latency, local.read_bandwidth), (110_000, bw));
        assert_eq!(
            (remote.read_latency, remote.read_bandwidth),
            (225_000, half)
        );
        let table = hmat(&[(0, 0), (1, 1)], &targets, Some(half)).unwrap();
        assert_eq!(&table[..4], b"HMAT");
        // Two MPDA structures (40 bytes each), then two 2x2 matrices (32 +
        // 4 domains + 4 entries, padded: 56 bytes each).
        assert_eq!(table.len(), 40 + 2 * 40 + 2 * 56);
        let latency = &table[120..176];
        // Access latency, in units of 10 ps: 11000 local, 22500 remote.
        assert_eq!(latency[9], 0);
        assert_eq!(&latency[24..32], &10u64.to_le_bytes());
        let entry = |m: &[u8], k: usize| u16::from_le_bytes([m[48 + 2 * k], m[49 + 2 * k]]);
        assert_eq!(
            (0..4).map(|k| entry(latency, k)).collect::<Vec<_>>(),
            [11_000, 22_500, 22_500, 11_000]
        );
        // Bandwidth in MB/s / 10: the remote one capped at half xGMI.
        let bandwidth = &table[176..232];
        assert_eq!(bandwidth[9], 3);
        assert_eq!(
            (0..4).map(|k| entry(bandwidth, k)).collect::<Vec<_>>(),
            [61_440, 12_800, 12_800, 61_440]
        );
        assert!(hmat(&[], &targets, None).is_none());
    }
}
