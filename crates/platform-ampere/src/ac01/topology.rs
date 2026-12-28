// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2021 - 2024, Ampere Computing LLC. All rights reserved.

//! AC01 socket-0 CPU enumeration order from edk2-platforms
//! AmpereAltraPkg/Library/AmpereCpuLib/AmpereCpuLibCommon.c.

use super::hob::{Handoff, SubNumaMode};
use tock_registers::{fields::FieldValue, register_bitfields};

const CORES: usize = 80;
const CORES_PER_CLUSTER: u8 = 2;
const CLUSTERS: usize = CORES / CORES_PER_CLUSTER as usize;

register_bitfields![u64,
    /// The affinity in MPIDR_EL1 (64 bit). Host builds lack `aarch64-cpu`.
    MPIDR [
        AFF0 OFFSET(0) NUMBITS(8) [],
        AFF1 OFFSET(8) NUMBITS(8) [],
        AFF2 OFFSET(16) NUMBITS(8) [],
        AFF3 OFFSET(32) NUMBITS(8) [],
    ],
];

register_bitfields![u32,
    /// Socket-0 ACPI processor UID layout from `AcpiMadt.c`.
    ACPI_UID [
        MEMBER OFFSET(0) NUMBITS(8) [],
        CLUSTER OFFSET(8) NUMBITS(8) [],
    ],
];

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

impl SubNumaMode {
    fn core_order(self) -> &'static [u8; CORES] {
        match self {
            Self::Monolithic => &MONOLITHIC,
            Self::Hemisphere => &HEMISPHERE,
            Self::Quadrant => &QUADRANT,
        }
    }

    fn nodes(self) -> u8 {
        match self {
            Self::Monolithic => 1,
            Self::Hemisphere => 2,
            Self::Quadrant => 4,
        }
    }
}

/// The affinity of core `member` of `cluster`.
fn affinity(cluster: u8, member: u8) -> FieldValue<u64, MPIDR::Register> {
    MPIDR::AFF3.val(0)
        + MPIDR::AFF2.val(cluster.into())
        + MPIDR::AFF1.val(member.into())
        + MPIDR::AFF0.val(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ufmt::derive::uDebug)]
pub enum Error {
    UnsupportedProduct,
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
    mode: SubNumaMode,
    enabled_clusters: u64,
}

impl Topology {
    pub fn from_handoff(info: &Handoff, boot_mpidr: u64) -> Result<Self, Error> {
        if !info.scu_product_id.is_ac01() {
            return Err(Error::UnsupportedProduct);
        }
        let [low, high, reserved0, reserved1] = info.cluster_enable;
        let enabled_clusters = u64::from(low) | (u64::from(high) << 32);
        if enabled_clusters == 0
            || enabled_clusters >> CLUSTERS != 0
            || reserved0 != 0
            || reserved1 != 0
        {
            return Err(Error::InvalidClusterMask);
        }
        if info
            .usable_dram()
            .any(|range| range.node >= info.subnuma_mode.nodes().into())
        {
            return Err(Error::InvalidDramNode);
        }
        let topology = Self {
            mode: info.subnuma_mode,
            enabled_clusters,
        };
        // The register has more than the affinity, such as the MT bit.
        let boot_affinity = boot_mpidr & affinity(0, 0).mask();
        if !topology.cpus().any(|cpu| cpu.mpidr == boot_affinity) {
            return Err(Error::BootCpuNotEnabled);
        }
        Ok(topology)
    }

    pub fn cpus(&self) -> impl Iterator<Item = Cpu> + '_ {
        let cores_per_node = CORES / usize::from(self.mode.nodes());
        (0u8..)
            .zip(self.mode.core_order().chunks(cores_per_node))
            .flat_map(|(node, cores)| cores.iter().map(move |&core| (node, core)))
            .map(|(node, core)| (node, core / CORES_PER_CLUSTER, core % CORES_PER_CLUSTER))
            .filter(|(_, cluster, _)| self.enabled_clusters & 1 << cluster != 0)
            .map(|(node, cluster, member)| Cpu {
                acpi_uid: (ACPI_UID::CLUSTER.val(cluster.into())
                    + ACPI_UID::MEMBER.val(member.into()))
                .value,
                mpidr: affinity(cluster, member).value,
                node,
            })
    }
}
