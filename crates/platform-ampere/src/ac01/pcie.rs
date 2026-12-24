// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2020 - 2023, Ampere Computing LLC. All rights reserved.

//! The PCIe root complexes of socket 0, from edk2-platforms AmpereAltraPkg
//! `Ac01.h`, `PcieInitPei` and `Ac01PcieLib`.
//!
//! Four root complexes (RCA0-3) have 16 lanes and up to 4 ports, four (RCB0-3)
//! have two sets of 8 lanes with up to 4 ports each. Each is a PCI segment of
//! its own, with port `n` as device `n + 1` on bus 0.

pub mod lanes;
#[cfg(all(feature = "bundle-bl33", target_arch = "aarch64"))]
mod phy;
#[cfg(all(feature = "bundle-bl33", target_arch = "aarch64"))]
mod port;
#[cfg(all(feature = "payload-uefi", target_arch = "aarch64"))]
pub mod smmu;
#[cfg(all(feature = "bundle-bl33", target_arch = "aarch64"))]
mod train;
#[cfg(all(feature = "bundle-bl33", target_arch = "aarch64"))]
pub use train::{Pcie, init};

use fstart_core::description::Range;
use fstart_pci::{PciEcamError, PciRole, PciRoot, PciRootInfo};
use lanes::Lanes;

pub const ROOT_COUNT: usize = 8;

/// What a link trained to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub width: u8,
    pub generation: u8,
}

/// 4 TiB for each root complex: its 64-bit window, then its registers and
/// its configuration space.
const BASES: [u64; ROOT_COUNT] = [
    0x3000_0000_0000,
    0x3400_0000_0000,
    0x3800_0000_0000,
    0x3c00_0000_0000,
    0x2000_0000_0000,
    0x2400_0000_0000,
    0x2800_0000_0000,
    0x2c00_0000_0000,
];
/// The 32-bit windows of a machine with one socket.
const WINDOWS_32: [Range; ROOT_COUNT] = [
    Range::new(0x4000_0000, 0x1000_0000),
    Range::new(0x5000_0000, 0x1000_0000),
    Range::new(0x6000_0000, 0x1000_0000),
    Range::new(0x7000_0000, 0x1000_0000),
    Range::new(0x0800_0000, 0x0800_0000),
    Range::new(0x1000_0000, 0x1000_0000),
    Range::new(0x2000_0000, 0x1000_0000),
    Range::new(0x3000_0000, 0x1000_0000),
];
const WINDOW_64_SIZE: u64 = 0x3ff_e000_0000;
const CSR_SIZE: u64 = 0x1000_0000;
/// The end of the 32-bit window is set aside for I/O ports, which are unused.
const IO_SIZE: u64 = 0x2000;

/// A root complex of socket 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RootComplex {
    index: usize,
    segment: u16,
}

impl RootComplex {
    /// Every root complex, with the PCI segment `segments` gives it.
    pub fn all(segments: [u16; ROOT_COUNT]) -> [Self; ROOT_COUNT] {
        core::array::from_fn(|index| Self {
            index,
            segment: segments[index],
        })
    }

    /// 0-3 for RCA0-3, 4-7 for RCB0-3.
    pub const fn index(self) -> usize {
        self.index
    }

    /// Its registers. The SMMU of the root complex comes first.
    pub const fn csr(self) -> Range {
        Range::new(BASES[self.index] + WINDOW_64_SIZE, CSR_SIZE)
    }

    /// The addresses it decodes: the 32-bit window, and the 64-bit window
    /// with its registers and configuration space behind it.
    pub const fn decoded(self) -> [Range; 2] {
        [
            WINDOWS_32[self.index],
            Range::new(BASES[self.index], WINDOW_64_SIZE + 2 * CSR_SIZE),
        ]
    }

    /// Its sets of lanes.
    pub const fn lanes(self) -> &'static [Lanes] {
        if self.index < 4 {
            &[Lanes::X16]
        } else {
            &[Lanes::X8, Lanes::X8]
        }
    }

    pub const fn info(self) -> PciRootInfo {
        PciRootInfo {
            segment: self.segment,
            ecam_base: self.csr().base + CSR_SIZE,
            bus_start: 0,
            bus_end: 0xff,
        }
    }

    /// Its windows, for the allocator and the ACPI tables.
    pub fn root(self) -> Result<PciRoot, PciEcamError> {
        let low = WINDOWS_32[self.index];
        PciRoot::new(
            self.info(),
            [
                PciRole::Window.mmio(low.base, low.size - IO_SIZE),
                PciRole::Window.mmio(BASES[self.index], WINDOW_64_SIZE),
                PciRole::Own.mmio(self.csr().base, 2 * CSR_SIZE),
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The MCFG and the root bridges of the ADLINK firmware's ACPI tables.
    #[test]
    fn the_windows_are_those_of_the_vendor_tables() {
        let roots = RootComplex::all([0x0c, 0x0d, 1, 0, 2, 3, 4, 5]);
        let root = roots[4].root().unwrap();
        assert_eq!(root.info().segment, 2);
        assert_eq!(root.info().ecam_base, 0x23ff_f000_0000);
        assert_eq!(root.forwarded()[0].base, 0x0800_0000);
        assert_eq!(root.forwarded()[1].end(), 0x23ff_e000_0000);
        assert_eq!(roots[3].info().ecam_base, 0x3fff_f000_0000);
        for (i, a) in roots.iter().enumerate() {
            for b in &roots[..i] {
                for (x, y) in a
                    .decoded()
                    .iter()
                    .flat_map(|x| b.decoded().map(|y| (*x, y)))
                {
                    assert!(x.base + x.size <= y.base || y.base + y.size <= x.base);
                }
            }
        }
    }
}
