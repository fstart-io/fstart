// SPDX-License-Identifier: MIT OR Apache-2.0
//! Phoenix's GPU before the OS: the public openSIL `GfxInitPhx`
//! (`xUSL/GFX/Phx/GfxInitPhx.c`, `ProgramUMARegister`) without its PEI
//! GOP parts. The ABL carves out the UMA and sets the GPU's frame buffer
//! location; the firmware copies the CPU's DRAM map into the GPU's
//! registers and caps the HD audio endpoints. The driver loads DMCUB and
//! sets every mode itself, so nothing here touches the display.
//!
//! The board's DDIs become the video BIOS's display paths
//! ([`display_paths`], openSIL `GfxIntegratedEnumerateAllConnectorsPhx`)
//! with the DRAM's type and channels ([`memory`]), for [`super::atom::patch`].
use super::atom::{EXT_PATHS, ExtPath, Memory};
use crate::{
    apob::{
        Apob,
        sysmap::{self, Hole},
    },
    smn::{Smn, apply, copy, rmw, write},
};
use fstart_pci::ConfigRegionAccess;

/// openSIL's `CfgMaxNumAudioEndpoints` default, which coreboot keeps.
const AUDIO_ENDPOINTS: u32 = 4;

/// The UMA the ABL carved out: the APOB system memory map's hole of type
/// 0 (openSIL `GetUmaInformation`), above 4 GiB on the Framework 16
/// (`0x2_8000_0000 + 0x2000_0000`).
pub fn uma(apob: &Apob<'_>) -> Result<Option<Hole>, &'static str> {
    let map = sysmap::first_system_memory_map(apob).map_err(|_| "GFX APOB")?;
    Ok(map.holes().find(|hole| hole.kind == 0 && hole.size != 0))
}

/// The DRAM map as the GPU's NBIO registers (SMN 0x6a340-0x6a358) and
/// the Azalia endpoint limit (0xe370), in `ProgramUMARegister`'s order.
/// `top_mem`/`top_mem2` are MSRs C001_001A/C001_001D.
///
/// After the NBIO's own top-of-memory and IOHC setup: four of the values
/// are copies of IOHC registers (SMN 0x13b1005c, 0x13b10060 and bits of
/// 0x13b00084, 0x13b0004c).
pub fn initialize(smn: &Smn<impl ConfigRegionAccess>, top_mem: u64, top_mem2: Option<u64>) {
    let tom2 = top_mem2.unwrap_or(0);
    let bit = |address, bit: u32| smn.read32(address) & (1 << bit);
    apply(
        smn,
        [
            rmw(0x6a350, 0xff80_0000, top_mem as u32),
            rmw(0x6a354, 0xff80_0001, tom2 as u32 | 1),
            rmw(0x6a358, 0xfff, (tom2 >> 32) as u32),
            copy(0x6a340, 0x13b1_005c),
            copy(0x6a344, 0x13b1_0060),
            rmw(0x6a34c, 1 << 3, bit(0x13b0_0084, 3)),
            rmw(0x6a348, 1 << 23, bit(0x13b0_004c, 23)),
            write(0xe370, (7 - AUDIO_ENDPOINTS) | 1 << 4),
        ],
    );
}

/// The DRAM as `ApplyIntegratedSysInfoOverridePhx` reads it from the two
/// UMCs: the type of their configuration (bits 2:0 of SMN 0x50100) and
/// the channels with a DIMM address mask (0x50020/0x50024).
pub fn memory(smn: &Smn<impl ConfigRegionAccess>) -> Result<Memory, &'static str> {
    let umcs = (0..2).map(|umc: u32| 0x5_0000 + (umc << 20));
    let kind = umcs
        .clone()
        .fold(0, |kind, umc| kind | smn.read32(umc + 0x100) & 7);
    let channels = umcs
        .filter(|umc| smn.read32(umc + 0x20) | smn.read32(umc + 0x24) != 0)
        .count() as u8;
    match kind {
        1 => Ok(Memory {
            kind: 0x22,
            channels,
        }),
        6 => Ok(Memory {
            kind: 0x23,
            channels,
        }),
        _ => Err("GFX DRAM type"),
    }
}

/// What a board wires to a DDI (openSIL `PCIe_CONNECTOR_TYPE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connector {
    Dp,
    Edp,
    Hdmi,
    /// DisplayPort alternate mode on a USB-C port.
    DpTypeC,
    /// DisplayPort on a USB-C capable DDI, without USB-C.
    DpNoTypeC,
    Unused,
}

/// One DDI: its connector and the AUX and HPD it uses (0-based).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ddi {
    pub connector: Connector,
    pub aux: u8,
    pub hpd: u8,
}

impl Ddi {
    /// A DDI whose AUX and HPD channels match `index`.
    pub const fn indexed(connector: Connector, index: u8) -> Self {
        Self {
            connector,
            aux: index,
            hpd: index,
        }
    }
}

/// The DDIs: 0 and 1 the PHYs A and B, 2 and 3 the USB4 PHYs, 4 the USB3
/// combo PHY.
pub const DDIS: usize = 5;

const DP2: u32 = 0x10_0000;
const UHBR10: u32 = 0x20_0000;
const HDMI_FRL: u32 = 0x1e00_0000;
const USB_C: u32 = 0x100;
const FIXED_VS: u32 = 0x2;
const DPIA: u32 = 0x2000_0000;

/// The video BIOS's external display paths for `ddis`, in DDI order, as
/// `GfxIntegratedEnumerateAllConnectorsPhx` builds them with openSIL's
/// defaults (USB4 DisplayPort tunnelling on both routers, no capability
/// overrides, FP7/FP8). The eDPs count LCD1, LCD2; the DisplayPorts and
/// then the HDMIs count DFP1-6, which sets their tag, ACPI ID and
/// connector enum.
pub fn display_paths(ddis: &[Ddi; DDIS]) -> [ExtPath; EXT_PATHS] {
    use Connector::*;
    let mut order = [0u16; DDIS];
    let mut edps = 0;
    for (i, ddi) in ddis.iter().enumerate() {
        if ddi.connector == Edp {
            edps += 1;
            order[i] = edps;
        }
    }
    let mut dfps = 0;
    for kinds in [&[Dp, DpTypeC, DpNoTypeC][..], &[Hdmi]] {
        for (i, ddi) in ddis.iter().enumerate() {
            if kinds.contains(&ddi.connector) {
                dfps += 1;
                order[i] = dfps;
            }
        }
    }
    const DFP: [(u16, u16); 6] = [
        (0x8, 0x210),
        (0x80, 0x220),
        (0x200, 0x230),
        (0x400, 0x240),
        (0x800, 0x250),
        (0x40, 0x260),
    ];
    let mut paths = [ExtPath::default(); EXT_PATHS];
    for (slot, (ddi, path)) in ddis.iter().zip(&mut paths).enumerate() {
        let n = order[slot];
        let dfp = DFP.get(usize::from(n).wrapping_sub(1)).copied();
        let (connector, (tag, acpi)) = match ddi.connector {
            Unused => continue,
            Edp if n == 1 => (0x3014, (0x2, 0x110)),
            Edp => (0x3014, (0x20, 0x120)),
            Hdmi => (0x300c, dfp.unwrap_or_default()),
            Dp | DpTypeC | DpNoTypeC => (0x3013, dfp.unwrap_or_default()),
        };
        let caps = match (ddi.connector, slot) {
            (Dp, _) => DP2 | UHBR10,
            (Hdmi, _) => HDMI_FRL,
            (DpTypeC, 2 | 3) => DPIA | FIXED_VS | USB_C | DP2 | UHBR10,
            (DpTypeC, 4) => USB_C | DP2 | UHBR10,
            (DpNoTypeC, 2 | 3) => DP2 | FIXED_VS | UHBR10,
            (DpNoTypeC, 4) => DP2 | UHBR10,
            _ => 0,
        };
        *path = ExtPath {
            device_tag: tag.into(),
            acpi_enum: acpi.into(),
            connector: (connector | n << 8).into(),
            aux: ddi.aux,
            hpd: ddi.hpd,
            ext_encoder: 0.into(),
            channel_mapping: 0xe4,
            pn_invert: 0,
            caps: caps.into(),
        };
    }
    paths
}
