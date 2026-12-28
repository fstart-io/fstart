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
use fstart_core::mmio::MmioWindow;
use fstart_pci::{PciEcamError, PciRole, PciRoot, PciRootInfo};

pub const ROOT_COUNT: usize = 8;

/// The two kinds of root complex.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootKind {
    /// 16 lanes in one group.
    A,
    /// Two groups of 8 lanes.
    B,
}

impl RootKind {
    /// The most ports it can have.
    pub const fn ports(self) -> u8 {
        match self {
            Self::A => 4,
            Self::B => 8,
        }
    }
}

/// A PCIe generation the root ports support.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum LinkSpeed {
    Gen1 = 1,
    Gen2 = 2,
    Gen3 = 3,
    Gen4 = 4,
}

impl LinkSpeed {
    pub const fn number(self) -> u8 {
        self as u8
    }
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
const CSR_SIZE: u32 = 0x1000_0000;
/// The end of the 32-bit window is set aside for I/O ports, which are unused.
const IO_SIZE: u64 = 0x2000;

/// A root complex of socket 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RootComplex {
    index: u8,
    segment: u16,
}

impl RootComplex {
    /// Every root complex, with the PCI segment `segments` gives it.
    pub fn all(segments: [u16; ROOT_COUNT]) -> [Self; ROOT_COUNT] {
        [0, 1, 2, 3, 4, 5, 6, 7].map(|index: u8| Self {
            index,
            segment: segments[usize::from(index)],
        })
    }

    /// 0-3 for RCA0-3, 4-7 for RCB0-3.
    pub const fn index(self) -> u8 {
        self.index
    }

    pub const fn kind(self) -> RootKind {
        match self.index {
            0..4 => RootKind::A,
            _ => RootKind::B,
        }
    }

    /// Its registers. The SMMU of the root complex comes first.
    pub const fn csr(self) -> Range {
        Range::new(BASES[self.index as usize] + WINDOW_64_SIZE, CSR_SIZE as u64)
    }

    /// [`Self::csr`], to access.
    ///
    /// # Safety
    ///
    /// They are mapped, and the caller owns what it accesses.
    pub unsafe fn registers(self) -> MmioWindow {
        // SAFETY: forwarded from the caller.
        unsafe { MmioWindow::new(self.csr().base as usize, CSR_SIZE) }
    }

    /// The addresses it decodes: the 32-bit window, and the 64-bit window
    /// with its registers and configuration space behind it.
    pub const fn decoded(self) -> [Range; 2] {
        [
            WINDOWS_32[self.index as usize],
            Range::new(
                BASES[self.index as usize],
                WINDOW_64_SIZE + 2 * CSR_SIZE as u64,
            ),
        ]
    }

    pub const fn info(self) -> PciRootInfo {
        PciRootInfo {
            segment: self.segment,
            ecam_base: self.csr().base + CSR_SIZE as u64,
            bus_start: 0,
            bus_end: 0xff,
        }
    }

    /// Its windows, for the allocator and the ACPI tables.
    pub fn root(self) -> Result<PciRoot, PciEcamError> {
        let low = WINDOWS_32[usize::from(self.index)];
        PciRoot::new(
            self.info(),
            [
                PciRole::Window.mmio(low.base, low.size - IO_SIZE),
                PciRole::Window.mmio(BASES[usize::from(self.index)], WINDOW_64_SIZE),
                // Not the registers before it: IORT gives the OS the SMMU there.
                PciRole::Own.mmio(self.info().ecam_base, self.info().ecam_size()),
            ],
        )
    }
}
