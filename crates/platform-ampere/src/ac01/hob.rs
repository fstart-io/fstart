// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2020 - 2024, Ampere Computing LLC. All rights reserved.

//! Wire format from edk2-platforms AmpereAltraPkg Include/Guid/PlatformInfoHob.h.
//! The padding is that of the producer's AArch64 natural alignment.

use super::{
    BL33, HOB,
    memory::{ACPI, SECURE_DRAM_BASE, SOC},
    pcie::RootComplex,
};
use core::mem::size_of;
use fstart_core::description::Range;
use heapless::Vec;
use zerocopy::little_endian::{U16, U32, U64};
use zerocopy::{FromBytes, Immutable, KnownLayout, Unaligned};

const GUID_EXTENSION: u16 = 0x0004;
const END_OF_LIST: u16 = 0xffff;
const HEADER_SIZE: usize = size_of::<HobHeader>();
/// 7f73e372-7183-4022-b376-7830326d79b4
const PLATFORM_INFO_GUID: [u8; 16] = [
    0x72, 0xe3, 0x73, 0x7f, 0x83, 0x71, 0x22, 0x40, 0xb3, 0x76, 0x78, 0x30, 0x32, 0x6d, 0x79, 0xb4,
];

const MAX_DRAM_REGIONS: usize = 16;
/// Size of `PLATFORM_DIMM_LIST` on AArch64 (`4 + 4 pad + 32 * 568`).
const DIMM_LIST_SIZE: usize = 18_184;
const DRAM_ALIGNMENT: u64 = 64 << 10;
const AC01_PRODUCT_ID: u32 = 0x01;

/// `EFI_HOB_GENERIC_HEADER`.
#[repr(C)]
#[derive(Clone, Copy, FromBytes, Immutable, KnownLayout, Unaligned)]
struct HobHeader {
    kind: U16,
    length: U16,
    reserved: U32,
}

/// `PLATFORM_DRAM_INFO`.
#[repr(C)]
#[derive(Clone, Copy, FromBytes, Immutable, KnownLayout, Unaligned)]
struct PlatformDramInfo {
    num_region: U32,
    _pad0: [u8; 4],
    _total_size: U64,
    base: [U64; MAX_DRAM_REGIONS],
    size: [U64; MAX_DRAM_REGIONS],
    node: [U64; MAX_DRAM_REGIONS],
    socket: [U64; MAX_DRAM_REGIONS],
    _max_speed: U32,
    _mcu_mask: [U32; 2],
    nvd_region: [U32; MAX_DRAM_REGIONS],
    _nvdimm_mode: [U32; 2],
    _pad1: [u8; 4],
}

impl PlatformDramInfo {
    fn regions(&self) -> Result<impl Iterator<Item = Result<DramRegion, Error>> + '_, Error> {
        let count = usize::try_from(self.num_region.get()).map_err(|_| Error::InvalidDram)?;
        if !(1..=MAX_DRAM_REGIONS).contains(&count) {
            return Err(Error::InvalidDram);
        }
        Ok((0..count).map(|index| self.region(index)))
    }

    fn region(&self, index: usize) -> Result<DramRegion, Error> {
        let (base, size) = (self.base[index].get(), self.size[index].get());
        let end = base.checked_add(size).ok_or(Error::InvalidDram)?;
        if self.socket[index].get() != 0 {
            return Err(Error::UnsupportedSocket);
        }
        if base < SECURE_DRAM_BASE
            || end > SOC.base
            || size == 0
            || !base.is_multiple_of(DRAM_ALIGNMENT)
            || !size.is_multiple_of(DRAM_ALIGNMENT)
        {
            return Err(Error::InvalidDram);
        }
        Ok(DramRegion {
            base,
            size,
            node: u32::try_from(self.node[index].get()).map_err(|_| Error::InvalidDram)?,
            nonvolatile: self.nvd_region[index].get() != 0,
        })
    }
}

/// `PLATFORM_INFO_HOB` up to `AHBCId`. What follows depends on its version.
#[repr(C)]
#[derive(Clone, Copy, FromBytes, Immutable, KnownLayout, Unaligned)]
struct PlatformInfoPrefix {
    _version: [u8; 2],
    _pad0: [u8; 6],
    _clocks: [U64; 5],
    _cpu_info: [u8; 128],
    _cpu_ver: [u8; 32],
    _sm_pm_pro_ver: [u8; 32],
    _sm_pm_pro_build: [u8; 32],
    dram_info: PlatformDramInfo,
    _dimm_list: [u8; DIMM_LIST_SIZE],
    cluster_enable: [[U32; 4]; 2],
    _fail_safe_status: U32,
    rc_disable_mask: [U32; 2],
    _reset_status: u8,
    _pad1: u8,
    _voltages: [U16; 8],
    _pad2: [u8; 2],
    scu_product_id: [U32; 2],
    _max_num_of_core: [u8; 2],
    _warranty: [u8; 2],
    subnuma_mode: [u8; 2],
    _avs_enable: [u8; 2],
    _avs_voltage_mv: [U32; 2],
    _turbo_capability: [u8; 2],
    _pad3: [u8; 2],
    _turbo_frequency: [U32; 2],
    _sku_max_turbo: [u8; 2],
    _sku_max_core: [u8; 2],
    ahbc_id: [U32; 2],
}

// `ahbc_id` is the last field, so this covers all the padding before it.
const _: () = assert!(size_of::<PlatformInfoPrefix>() == 19_184);

/// Ampere NUMA Control mode from `AmpereCpuLib.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SubNumaMode {
    Monolithic = 0,
    Hemisphere = 1,
    Quadrant = 2,
}

impl TryFrom<u8> for SubNumaMode {
    type Error = Error;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Monolithic),
            1 => Ok(Self::Hemisphere),
            2 => Ok(Self::Quadrant),
            _ => Err(Error::UnsupportedSubNumaMode),
        }
    }
}

/// Raw `ScuProductId` word from `PLATFORM_INFO_HOB`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScuProductId(pub u32);

impl ScuProductId {
    pub const fn is_ac01(self) -> bool {
        (self.0 & 0xff) == AC01_PRODUCT_ID
    }
}

/// Raw `AHBCId` word from `PLATFORM_INFO_HOB`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AhbcId(pub u32);

impl AhbcId {
    /// Whether some root ports only run at Gen1, `PCIE_ERRATA_SPEED1` in
    /// EDK2's `RootComplexNVParam.c`.
    pub const fn has_pcie_gen1_erratum(self) -> bool {
        matches!(self.0, 0x2_0100 | 0x2_1100)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ufmt::derive::uDebug)]
pub enum Error {
    InvalidList,
    DuplicatePlatformInfo,
    MissingPlatformInfo,
    TruncatedPlatformInfo,
    UnsupportedSocket,
    UnsupportedSubNumaMode,
    InvalidDram,
    /// A window this firmware uses is not in volatile RAM.
    FirmwareOutsideDram,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DramRegion {
    pub base: u64,
    pub size: u64,
    pub node: u32,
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
    pub ahbc_id: AhbcId,
    pub scu_product_id: ScuProductId,
    pub subnuma_mode: SubNumaMode,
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

    /// Whether `root` is fused off in `rc_disable_mask`.
    pub const fn is_rc_disabled(&self, root: RootComplex) -> bool {
        self.rc_disable_mask & 1 << root.index() != 0
    }
}

/// A 32-core machine with 32 GiB in two banks and every root complex on, for
/// the ACPICA check of the tables.
#[cfg(feature = "host")]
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
        ahbc_id: AhbcId(0x2_2100),
        scu_product_id: ScuProductId(AC01_PRODUCT_ID),
        subnuma_mode: SubNumaMode::Monolithic,
    }
}

fn platform_info(bytes: &[u8]) -> Result<&[u8], Error> {
    let mut rest = bytes;
    let mut platform = None;
    loop {
        let (header, _) = HobHeader::ref_from_prefix(rest).map_err(|_| Error::InvalidList)?;
        let len = usize::from(header.length.get());
        if len < HEADER_SIZE || header.reserved.get() != 0 {
            return Err(Error::InvalidList);
        }
        let record = rest.get(..len).ok_or(Error::InvalidList)?;
        match header.kind.get() {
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
    let (prefix, _) =
        PlatformInfoPrefix::ref_from_prefix(info).map_err(|_| Error::TruncatedPlatformInfo)?;
    if prefix.cluster_enable[1].iter().any(|word| word.get() != 0) {
        return Err(Error::UnsupportedSocket);
    }
    let mut dram = prefix
        .dram_info
        .regions()?
        .collect::<Result<Vec<_, MAX_DRAM_REGIONS>, _>>()?;
    dram.as_mut_slice().sort_unstable_by_key(|range| range.base);
    if dram.windows(2).any(|pair| pair[0].end() > pair[1].base) {
        return Err(Error::InvalidDram);
    }
    let backed = |range| dram.iter().any(|r| !r.nonvolatile && r.contains(range));
    if ![HOB, ACPI, BL33].into_iter().all(backed) {
        return Err(Error::FirmwareOutsideDram);
    }
    Ok(Handoff {
        dram,
        cluster_enable: prefix.cluster_enable[0].map(U32::get),
        rc_disable_mask: prefix.rc_disable_mask[0].get(),
        ahbc_id: AhbcId(prefix.ahbc_id[0].get()),
        scu_product_id: ScuProductId(prefix.scu_product_id[0].get()),
        subnuma_mode: SubNumaMode::try_from(prefix.subnuma_mode[0])?,
    })
}
