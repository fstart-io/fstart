// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Phoenix die's GPU before the OS. The ABL carves out the UMA and
//! sets the GPU's frame buffer location; the firmware copies the CPU's
//! DRAM map into the GPU's registers and caps the HD audio endpoints. The
//! OS's driver loads the display firmware and sets every mode itself, so
//! nothing here touches the display.
//!
//! The board's DDIs become the video BIOS's display paths
//! ([`display_paths`]) with the DRAM's type and channels ([`memory`]), for
//! [`super::atom::VideoBios::with_displays`].
use super::atom::{EXT_PATHS, ExtPath, Memory, MemoryType, ObjectId, PathCaps};
use crate::{
    apob::{
        Apob,
        sysmap::{self, Hole},
    },
    nbio::iohc::{
        NB_MMIOBASE, NB_MMIOLIMIT, NB_PCI_ARB, NB_PCI_CTRL, NbPciArb, NbPciCtrl, TopOfDram,
    },
    smn::{Smn, SmnReg},
};
use fstart_pci::ConfigRegionAccess;
use tock_registers::{
    fields::FieldValue,
    interfaces::{ReadWriteable, Readable, Writeable},
    register_bitfields,
};

register_bitfields![u32,
    /// The GPU's NB_LOWER_TOP_OF_DRAM2 (SMN 0x6A354), 32 bits.
    GpuLowerTopOfDram2 [
        ENABLE OFFSET(0) NUMBITS(1) [],
        /// Below the field: TOM2\[22\], which TOP_MEM2 has and the IOHC's
        /// register has not.
        TOM2_4M OFFSET(22) NUMBITS(1) [],
        /// TOM2\[31:23\].
        TOM2 OFFSET(23) NUMBITS(9) []
    ],
    /// The GPU's NB_UPPER_TOP_OF_DRAM2 (SMN 0x6A358), 32 bits.
    GpuUpperTopOfDram2 [
        /// TOM2\[43:32\].
        TOM2 OFFSET(0) NUMBITS(12) []
    ],
    /// The HD audio function's endpoints (SMN 0xE370), 32 bits.
    AudioEndpoints [
        /// Seven less the endpoints the function offers.
        WITHHELD OFFSET(0) NUMBITS(3) [],
        /// Not publicly named.
        BIT4 OFFSET(4) NUMBITS(1) []
    ],
    /// A UMC's DramConfiguration (SMN 0x50100 + UMC * 0x100000), 32
    /// bits.
    DramConfiguration [
        DDR_TYPE OFFSET(0) NUMBITS(3) [
            Ddr5 = 1
        ]
    ]
];

/// The GPU's copies of the root complex's DRAM map (SMN 0x6A340-0x6A358),
/// each named after the IOHC register it copies.
const GPU_MMIOBASE: SmnReg = SmnReg::new(0x6_a340);
const GPU_MMIOLIMIT: SmnReg = SmnReg::new(0x6_a344);
const GPU_PCI_CTRL: SmnReg<NbPciCtrl::Register> = SmnReg::new(0x6_a348);
const GPU_PCI_ARB: SmnReg<NbPciArb::Register> = SmnReg::new(0x6_a34c);
const GPU_TOP_OF_DRAM: SmnReg<TopOfDram::Register> = SmnReg::new(0x6_a350);
const GPU_LOWER_TOP_OF_DRAM2: SmnReg<GpuLowerTopOfDram2::Register> = SmnReg::new(0x6_a354);
const GPU_UPPER_TOP_OF_DRAM2: SmnReg<GpuUpperTopOfDram2::Register> = SmnReg::new(0x6_a358);
const AUDIO_ENDPOINTS: SmnReg<AudioEndpoints::Register> = SmnReg::new(0xe370);

/// The address masks of UMC0's two DIMMs and its DRAM configuration; a
/// UMC's registers are [`UMC_STRIDE`] behind those of the one before.
const ADDRESS_MASKS: [SmnReg; 2] = [SmnReg::new(0x5_0020), SmnReg::new(0x5_0024)];
const DRAM_CONFIGURATION: SmnReg<DramConfiguration::Register> = SmnReg::new(0x5_0100);
const UMC_STRIDE: u32 = 0x10_0000;
/// A UMC is one 32-bit subchannel: a DDR5 channel is a pair of them.
const UMC_PAIRS: [[u32; 2]; 2] = [[0, 1], [2, 3]];

/// The HD audio endpoints the GPU offers.
const ENDPOINTS: u32 = 4;

/// The UMA the ABL carved out: the APOB system memory map's hole of type
/// 0. It can lie above 4 GiB.
pub fn uma(apob: &Apob<'_>) -> Result<Option<Hole>, &'static str> {
    let map = sysmap::first_system_memory_map(apob).map_err(|_| "GFX APOB")?;
    Ok(map.holes().find(|hole| hole.kind == 0 && hole.size != 0))
}

/// The DRAM map as the GPU's NBIO registers and the HD audio function's
/// endpoint limit, in the vendor firmware's order. `top_mem`/`top_mem2`
/// are MSRs C001_001A/C001_001D; without a TOM2 the GPU's two TOM2
/// registers are left alone.
///
/// After the NBIO's own top-of-memory and IOHC setup: four of the values
/// are copies of IOHC registers (NB_MMIOBASE, NB_MMIOLIMIT, NB_PCI_ARB's
/// VGA hole and NB_PCI_CTRL's MMIO enable).
pub fn initialize(smn: &Smn<impl ConfigRegionAccess>, top_mem: u64, top_mem2: Option<u64>) {
    let vga_hole = smn.reg(NB_PCI_ARB).read(NbPciArb::VGA_HOLE);
    let mmio_enable = smn.reg(NB_PCI_CTRL).read(NbPciCtrl::MMIO_ENABLE);
    smn.reg(GPU_TOP_OF_DRAM)
        .modify(TopOfDram::TOM.val((top_mem >> 23) as u32));
    if let Some(tom2) = top_mem2.filter(|&tom2| tom2 != 0) {
        // TOM2 counts in 4 MiB and the field in 8: the odd step goes
        // into the bit below the field, and nothing clears it.
        let odd = match tom2 & (1 << 22) {
            0 => FieldValue::none(),
            _ => GpuLowerTopOfDram2::TOM2_4M::SET,
        };
        smn.reg(GPU_LOWER_TOP_OF_DRAM2).modify(
            GpuLowerTopOfDram2::TOM2.val((tom2 >> 23) as u32)
                + GpuLowerTopOfDram2::ENABLE::SET
                + odd,
        );
        smn.reg(GPU_UPPER_TOP_OF_DRAM2)
            .modify(GpuUpperTopOfDram2::TOM2.val((tom2 >> 32) as u32));
    }
    smn.reg(GPU_MMIOBASE).set(smn.reg(NB_MMIOBASE).get());
    smn.reg(GPU_MMIOLIMIT).set(smn.reg(NB_MMIOLIMIT).get());
    smn.reg(GPU_PCI_ARB)
        .modify(NbPciArb::VGA_HOLE.val(vga_hole));
    smn.reg(GPU_PCI_CTRL)
        .modify(NbPciCtrl::MMIO_ENABLE.val(mmio_enable));
    // The whole register: its other bits are written as zero.
    smn.reg(AUDIO_ENDPOINTS)
        .write(AudioEndpoints::WITHHELD.val(7 - ENDPOINTS) + AudioEndpoints::BIT4::SET);
}

/// The DRAM as the UMCs with a DIMM have it: a pair of UMCs of which one
/// has a DIMM address mask is a channel, and its configuration says the
/// type. DDR5 only.
pub fn memory(smn: &Smn<impl ConfigRegionAccess>) -> Result<Memory, &'static str> {
    let fitted = |umc: &u32| {
        ADDRESS_MASKS.iter().any(|mask| {
            let mask = smn.reg(mask.offset(umc * UMC_STRIDE)).get();
            // A UMC that does not answer has none.
            mask != 0 && mask != u32::MAX
        })
    };
    UMC_PAIRS
        .iter()
        .filter_map(|pair| pair.iter().copied().find(fitted))
        .try_fold(0u8, |channels, umc| {
            smn.reg(DRAM_CONFIGURATION.offset(umc * UMC_STRIDE))
                .matches_all(DramConfiguration::DDR_TYPE::Ddr5)
                .then_some(channels + 1)
        })
        .filter(|&channels| channels != 0)
        .map(|channels| Memory {
            kind: MemoryType::Ddr5,
            channels,
        })
        .ok_or("GFX DRAM type")
}

/// The PCI device ID in the video BIOS image of the GPU `device`: AMD ships
/// one image, Phoenix's (15BFh), for Hawk Point's GPU too.
pub const fn video_bios_device(device: u16) -> u16 {
    match device {
        0x1900 => 0x15bf,
        device => device,
    }
}

/// What a board wires to a DDI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connector {
    Dp,
    Edp,
    Hdmi,
    /// DisplayPort alternate mode on a USB-C port.
    DpTypeC,
    Unused,
}

/// The DDIs: 0 and 1 the PHYs A and B, 2 and 3 the USB4 PHYs, 4 the USB3
/// combo PHY. A DDI uses the AUX channel and the HPD input of its number.
pub const DDIS: usize = 5;

/// The video BIOS's external display paths for `ddis`, in DDI order, for
/// the FP7 and FP8 packages with USB4 DisplayPort tunnelling on both
/// routers. The eDPs count LCD1, LCD2; the DisplayPorts and
/// then the HDMIs count DFP1-6, which sets their tag, ACPI ID and
/// connector enum.
pub fn display_paths(ddis: &[Connector; DDIS]) -> [ExtPath; EXT_PATHS] {
    use Connector::*;
    let mut order = [0u16; DDIS];
    let mut edps = 0;
    for (i, &connector) in ddis.iter().enumerate() {
        if connector == Edp {
            edps += 1;
            order[i] = edps;
        }
    }
    let mut dfps = 0;
    for kinds in [&[Dp, DpTypeC][..], &[Hdmi]] {
        for (i, connector) in ddis.iter().enumerate() {
            if kinds.contains(connector) {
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
    for ((ddi, (&wired, &n)), path) in (0u8..).zip(ddis.iter().zip(&order)).zip(&mut paths) {
        let dfp = DFP.get(usize::from(n).wrapping_sub(1)).copied();
        let (connector, (tag, acpi)) = match wired {
            Unused => continue,
            Edp if n == 1 => (ObjectId::ID::Edp, (0x2, 0x110)),
            Edp => (ObjectId::ID::Edp, (0x20, 0x120)),
            Hdmi => (ObjectId::ID::Hdmi, dfp.unwrap_or_default()),
            Dp | DpTypeC => (ObjectId::ID::DisplayPort, dfp.unwrap_or_default()),
        };
        let dp2 = PathCaps::DP2::SET + PathCaps::UHBR10::SET;
        let caps = match (wired, ddi) {
            (Dp, _) => dp2.value,
            (Hdmi, _) => PathCaps::HDMI_FRL.val(0xf).value,
            (DpTypeC, 2 | 3) => {
                (PathCaps::DPIA::SET + PathCaps::FIXED_VS::SET + PathCaps::USB_C::SET + dp2).value
            }
            (DpTypeC, 4) => (PathCaps::USB_C::SET + dp2).value,
            _ => 0,
        };
        *path = ExtPath {
            device_tag: tag.into(),
            acpi_enum: acpi.into(),
            connector: (ObjectId::KIND::Connector + connector + ObjectId::ENUM.val(n))
                .value
                .into(),
            aux: ddi,
            hpd: ddi,
            ext_encoder: 0.into(),
            channel_mapping: 0xe4,
            pn_invert: 0,
            caps: caps.into(),
        };
    }
    paths
}
