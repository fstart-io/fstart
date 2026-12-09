// SPDX-License-Identifier: MIT OR Apache-2.0
//! Phoenix's GPU before the OS: the public openSIL `GfxInitPhx`
//! (`xUSL/GFX/Phx/GfxInitPhx.c`, `ProgramUMARegister`) without its PEI
//! GOP parts. The ABL carves out the UMA and sets the GPU's frame buffer
//! location; the firmware copies the CPU's DRAM map into the GPU's
//! registers and caps the HD audio endpoints. The driver loads DMCUB and
//! sets every mode itself, so nothing here touches the display.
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
pub fn uma(apob: &Apob<'_>) -> Result<Hole, &'static str> {
    let map = sysmap::first_system_memory_map(apob).map_err(|_| "GFX APOB")?;
    map.holes()
        .find(|hole| hole.kind == 0 && hole.size != 0)
        .ok_or("GFX UMA")
}

/// The DRAM map as the GPU's NBIO registers (SMN 0x6a340-0x6a358) and
/// the Azalia endpoint limit (0xe370), in `ProgramUMARegister`'s order.
/// `top_mem`/`top_mem2` are MSRs C001_001A/C001_001D.
///
/// After the NBIO's own top-of-memory and IOHC setup: four of the values
/// are copies of IOHC registers (SMN 0x13b1005c, 0x13b10060 and bits of
/// 0x13b00084, 0x13b0004c).
pub fn initialize(
    smn: &Smn<impl ConfigRegionAccess>,
    top_mem: u64,
    top_mem2: Option<u64>,
) {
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
