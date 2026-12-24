// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2020 - 2024, Ampere Computing LLC. All rights reserved.

//! Wire format from edk2-platforms AmpereAltraPkg Include/Guid/PlatformInfoHob.h.
//! Offsets describe the producer's AArch64 natural alignment, so no host ABI or
//! alignment is imposed when decoding untrusted bytes.

use super::{
    BL33, HOB,
    memory::{ACPI, SECURE_DRAM_BASE, SOC},
};
use fstart_core::description::Range;
use heapless::Vec;

const GUID_EXTENSION: u16 = 0x0004;
const END_OF_LIST: u16 = 0xffff;
const HEADER_SIZE: usize = 8;
const PLATFORM_INFO_GUID: [u8; 16] = [
    0x72, 0xe3, 0x73, 0x7f, 0x83, 0x71, 0x22, 0x40, 0xb3, 0x76, 0x78, 0x30, 0x32, 0x6d, 0x79, 0xb4,
];

const MAX_DRAM_REGIONS: usize = 16;
const DRAM_COUNT: usize = 272;
const DRAM_BASES: usize = 288;
const DRAM_SIZES: usize = 416;
const DRAM_NODES: usize = 544;
const DRAM_SOCKETS: usize = 672;
const DRAM_NVDIMM_FLAGS: usize = 812;
const CLUSTER_ENABLE: usize = 19072;
const RC_DISABLE_MASK: usize = 19108;
const SCU_PRODUCT_ID: usize = 19136;
const SUBNUMA: usize = 19148;
const AHBC_ID: usize = 19176;
// The stable prefix extends through AHBCId (not the versioned TPM/ECID suffix).
const PLATFORM_INFO_MIN: usize = 19184;

const DRAM_ALIGNMENT: u64 = 64 << 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ufmt::derive::uDebug)]
pub enum Error {
    InvalidList,
    DuplicatePlatformInfo,
    MissingPlatformInfo,
    TruncatedPlatformInfo,
    UnsupportedSocket,
    InvalidDram,
    /// A window this firmware uses is not in volatile RAM.
    FirmwareOutsideDram,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DramRegion {
    pub base: u64,
    pub size: u64,
    pub node: u64,
    pub nonvolatile: bool,
}

impl DramRegion {
    pub fn end(self) -> u64 {
        self.base + self.size
    }

    /// The parts of the region below and above `hole`.
    pub fn without(self, hole: Range) -> impl Iterator<Item = Range> {
        let end = self.end();
        [
            (self.base, end.min(hole.base)),
            (self.base.max(hole.base + hole.size), end),
        ]
        .into_iter()
        .filter(|(start, end)| start < end)
        .map(|(start, end)| Range::new(start, end - start))
    }

    fn contains(self, range: Range) -> bool {
        self.base <= range.base && range.base + range.size <= self.end()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Handoff {
    dram: Vec<DramRegion, MAX_DRAM_REGIONS>,
    pub cluster_enable: [u32; 4],
    pub rc_disable_mask: u32,
    pub ahbc_id: u32,
    pub scu_product_id: u32,
    pub subnuma_mode: u8,
}

impl Handoff {
    /// Volatile RAM above TF-A's memory and its HOB list. BL33 runs from it.
    pub fn usable_dram(&self) -> impl Iterator<Item = DramRegion> + '_ {
        let start = HOB.base + HOB.size;
        self.dram.iter().filter_map(move |range| {
            let base = range.base.max(start);
            (!range.nonvolatile && base < range.end()).then(|| DramRegion {
                base,
                size: range.end() - base,
                ..*range
            })
        })
    }
}

/// A 32-core machine with 32 GiB in two banks and every root complex on, for
/// the ACPICA check of the tables and for tests.
#[cfg(any(test, feature = "host"))]
pub(crate) fn example() -> Handoff {
    let bank = |base, size| DramRegion {
        base,
        size,
        node: 0,
        nonvolatile: false,
    };
    Handoff {
        dram: Vec::from_iter([
            bank(SECURE_DRAM_BASE, 0x8000_0000),
            bank(0x800_0000_0000, 0x7_8000_0000),
        ]),
        cluster_enable: [0xffff, 0, 0, 0],
        rc_disable_mask: 0,
        ahbc_id: 0x2_2100,
        scu_product_id: 1,
        subnuma_mode: 0,
    }
}

fn platform_info(bytes: &[u8]) -> Result<&[u8], Error> {
    if bytes.len() > HOB.size as usize {
        return Err(Error::InvalidList);
    }
    let mut rest = bytes;
    let mut platform = None;
    loop {
        let header = rest.get(..HEADER_SIZE).ok_or(Error::InvalidList)?;
        let kind = u16::from_le_bytes([header[0], header[1]]);
        let len = usize::from(u16::from_le_bytes([header[2], header[3]]));
        if len < HEADER_SIZE || header[4..] != [0; 4] {
            return Err(Error::InvalidList);
        }
        let record = rest.get(..len).ok_or(Error::InvalidList)?;
        match kind {
            END_OF_LIST if len == HEADER_SIZE => return platform.ok_or(Error::MissingPlatformInfo),
            END_OF_LIST => return Err(Error::InvalidList),
            GUID_EXTENSION => {
                let (guid, data) = record[HEADER_SIZE..]
                    .split_at_checked(PLATFORM_INFO_GUID.len())
                    .ok_or(Error::InvalidList)?;
                if guid == PLATFORM_INFO_GUID && platform.replace(data).is_some() {
                    return Err(Error::DuplicatePlatformInfo);
                }
            }
            _ => {}
        }
        rest = rest
            .get(len.next_multiple_of(8)..)
            .ok_or(Error::InvalidList)?;
    }
}

/// Validate the list up to its terminator, require a unique platform GUID,
/// and reject unsupported sockets or inconsistent physical memory before use.
pub fn parse(bytes: &[u8]) -> Result<Handoff, Error> {
    let info = platform_info(bytes)?;
    if info.len() < PLATFORM_INFO_MIN {
        return Err(Error::TruncatedPlatformInfo);
    }
    let word = |at| u32::from_le_bytes(info[at..at + 4].try_into().unwrap());
    let quad = |at| u64::from_le_bytes(info[at..at + 8].try_into().unwrap());
    if (0..4).any(|i| word(CLUSTER_ENABLE + 16 + i * 4) != 0) {
        return Err(Error::UnsupportedSocket);
    }
    let count = word(DRAM_COUNT) as usize;
    if !(1..=MAX_DRAM_REGIONS).contains(&count) {
        return Err(Error::InvalidDram);
    }
    let mut dram = Vec::<DramRegion, MAX_DRAM_REGIONS>::new();
    for i in 0..count {
        let base = quad(DRAM_BASES + i * 8);
        let size = quad(DRAM_SIZES + i * 8);
        let end = base.checked_add(size).ok_or(Error::InvalidDram)?;
        if quad(DRAM_SOCKETS + i * 8) != 0 {
            return Err(Error::UnsupportedSocket);
        }
        if base < SECURE_DRAM_BASE
            || end > SOC.base
            || size == 0
            || base % DRAM_ALIGNMENT != 0
            || size % DRAM_ALIGNMENT != 0
            || dram.iter().any(|r| base < r.end() && r.base < end)
        {
            return Err(Error::InvalidDram);
        }
        dram.push(DramRegion {
            base,
            size,
            node: quad(DRAM_NODES + i * 8),
            nonvolatile: word(DRAM_NVDIMM_FLAGS + i * 4) != 0,
        })
        .map_err(|_| Error::InvalidDram)?;
    }
    dram.as_mut_slice().sort_unstable_by_key(|range| range.base);
    let backed = |range| dram.iter().any(|r| !r.nonvolatile && r.contains(range));
    if ![HOB, ACPI, BL33].into_iter().all(backed) {
        return Err(Error::FirmwareOutsideDram);
    }
    Ok(Handoff {
        dram,
        cluster_enable: core::array::from_fn(|i| word(CLUSTER_ENABLE + i * 4)),
        rc_disable_mask: word(RC_DISABLE_MASK),
        ahbc_id: word(AHBC_ID),
        scu_product_id: word(SCU_PRODUCT_ID),
        subnuma_mode: info[SUBNUMA],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hole_splits_its_bank_and_leaves_others_whole() {
        let parts: Vec<_, 4> = example()
            .usable_dram()
            .flat_map(|bank| bank.without(BL33))
            .map(|part| (part.base, part.base + part.size))
            .collect();
        assert_eq!(
            parts,
            [
                (0x9008_0000, 0x9200_0000),
                (0x9274_0000, 0x1_0000_0000),
                (0x800_0000_0000, 0x807_8000_0000)
            ]
        );
    }
}
