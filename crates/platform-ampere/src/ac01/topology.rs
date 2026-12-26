// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2021 - 2024, Ampere Computing LLC. All rights reserved.

//! AC01 socket-0 CPU enumeration order from edk2-platforms
//! AmpereAltraPkg/Library/AmpereCpuLib/AmpereCpuLibCommon.c.

use super::hob::Handoff;

const CORES: usize = 80;
const CORES_PER_CLUSTER: u8 = 2;
const CLUSTERS: usize = CORES / CORES_PER_CLUSTER as usize;

const MONOLITHIC: [u8; CORES] = [
    36, 37, 40, 41, 52, 53, 56, 57, 32, 33, 44, 45, 48, 49, 60, 61, 20, 21, 24, 25, 68, 69, 72, 73,
    16, 17, 28, 29, 64, 65, 76, 77, 4, 5, 8, 9, 0, 1, 12, 13, 38, 39, 42, 43, 54, 55, 58, 59, 34,
    35, 46, 47, 50, 51, 62, 63, 22, 23, 26, 27, 70, 71, 74, 75, 18, 19, 30, 31, 66, 67, 78, 79, 6,
    7, 10, 11, 2, 3, 14, 15,
];
const HEMISPHERE: [u8; CORES] = [
    32, 33, 48, 49, 16, 17, 64, 65, 36, 37, 52, 53, 0, 1, 20, 21, 68, 69, 4, 5, 34, 35, 50, 51, 18,
    19, 66, 67, 38, 39, 54, 55, 2, 3, 22, 23, 70, 71, 6, 7, 44, 45, 60, 61, 28, 29, 76, 77, 40, 41,
    56, 57, 12, 13, 24, 25, 72, 73, 8, 9, 46, 47, 62, 63, 30, 31, 78, 79, 42, 43, 58, 59, 14, 15,
    26, 27, 74, 75, 10, 11,
];
const QUADRANT: [u8; CORES] = [
    16, 17, 32, 33, 0, 1, 20, 21, 4, 5, 18, 19, 34, 35, 2, 3, 22, 23, 6, 7, 48, 49, 64, 65, 52, 53,
    68, 69, 36, 37, 50, 51, 66, 67, 54, 55, 70, 71, 38, 39, 28, 29, 44, 45, 12, 13, 24, 25, 8, 9,
    30, 31, 46, 47, 14, 15, 26, 27, 10, 11, 60, 61, 76, 77, 56, 57, 72, 73, 40, 41, 62, 63, 78, 79,
    58, 59, 74, 75, 42, 43,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, ufmt::derive::uDebug)]
pub enum Error {
    UnsupportedProduct,
    UnsupportedSubNumaMode,
    InvalidClusterMask,
    BootCpuNotEnabled,
    InvalidDramNode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cpu {
    pub acpi_uid: u32,
    pub mpidr: u64,
    pub node: u8,
}

pub struct Topology {
    order: &'static [u8; CORES],
    enabled_clusters: u64,
    nodes: usize,
}

impl Topology {
    pub fn from_handoff(info: &Handoff, boot_mpidr: u64) -> Result<Self, Error> {
        if info.scu_product_id & 0xff != 0x01 {
            return Err(Error::UnsupportedProduct);
        }
        let (order, nodes) = match info.subnuma_mode {
            0 => (&MONOLITHIC, 1),
            1 => (&HEMISPHERE, 2),
            2 => (&QUADRANT, 4),
            _ => return Err(Error::UnsupportedSubNumaMode),
        };
        let [low, high, reserved0, reserved1] = info.cluster_enable;
        let enabled_clusters = u64::from(low) | (u64::from(high) << 32);
        if enabled_clusters == 0
            || enabled_clusters >> CLUSTERS != 0
            || reserved0 != 0
            || reserved1 != 0
        {
            return Err(Error::InvalidClusterMask);
        }
        if info.usable_dram().any(|range| range.node >= nodes as u64) {
            return Err(Error::InvalidDramNode);
        }
        let topology = Self {
            order,
            enabled_clusters,
            nodes,
        };
        // Clear non-affinity bits of MPIDR_EL1 (e.g. RES1 and MT).
        const AFFINITY_MASK: u64 = 0x00ff_00ff_ffff;
        if !topology
            .cpus()
            .any(|cpu| cpu.mpidr == boot_mpidr & AFFINITY_MASK)
        {
            return Err(Error::BootCpuNotEnabled);
        }
        Ok(topology)
    }

    pub fn cpus(&self) -> impl Iterator<Item = Cpu> + '_ {
        self.order
            .iter()
            .copied()
            .enumerate()
            .filter_map(|(index, core)| {
                let cluster = core / CORES_PER_CLUSTER;
                let member = core % CORES_PER_CLUSTER;
                (self.enabled_clusters & (1u64 << cluster) != 0).then_some(Cpu {
                    acpi_uid: (u32::from(cluster) << 8) | u32::from(member),
                    mpidr: (u64::from(cluster) << 16) | (u64::from(member) << 8),
                    node: (index / (CORES / self.nodes)) as u8,
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ac01::hob::example;

    #[test]
    fn sparse_hemisphere_topology_uses_ampere_uid_and_affinity() {
        let mut info = example();
        info.subnuma_mode = 1;
        // Clusters 0/16 are in node 0, cluster 22 in node 1.
        info.cluster_enable = [1 | 1 << 16 | 1 << 22, 0, 0, 0];
        let topology = Topology::from_handoff(&info, 0x8000_0100).unwrap();
        let cpus: heapless::Vec<_, CORES> = topology.cpus().collect();
        assert_eq!(
            cpus.as_slice(),
            &[
                Cpu {
                    acpi_uid: 0x1000,
                    mpidr: 0x100000,
                    node: 0
                },
                Cpu {
                    acpi_uid: 0x1001,
                    mpidr: 0x100100,
                    node: 0
                },
                Cpu {
                    acpi_uid: 0,
                    mpidr: 0,
                    node: 0
                },
                Cpu {
                    acpi_uid: 1,
                    mpidr: 0x100,
                    node: 0
                },
                Cpu {
                    acpi_uid: 0x1600,
                    mpidr: 0x160000,
                    node: 1
                },
                Cpu {
                    acpi_uid: 0x1601,
                    mpidr: 0x160100,
                    node: 1
                },
            ]
        );
    }

    #[test]
    fn rejects_wrong_product_bad_masks_and_disabled_boot_affinity() {
        let mut info = example();
        assert!(matches!(
            Topology::from_handoff(&info, 0x3f_0000),
            Err(Error::BootCpuNotEnabled)
        ));
        info.cluster_enable[1] = 1 << 8;
        assert!(matches!(
            Topology::from_handoff(&info, 0),
            Err(Error::InvalidClusterMask)
        ));
        info.scu_product_id = 2;
        assert!(matches!(
            Topology::from_handoff(&info, 0),
            Err(Error::UnsupportedProduct)
        ));
    }
}
