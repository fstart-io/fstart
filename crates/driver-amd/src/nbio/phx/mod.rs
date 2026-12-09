// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Phoenix (and Hawk Point) NBIO: one IOHC on bus 0 with the IOHC0
//! register addresses ([`super::iohc`]), its early init before PCI
//! enumeration in the order of openSIL's `InitializeNbioPhxTp1` (which the
//! FW16 unit ran under coreboot) and the vendor's AmdNbioPei:
//!
//! 1. the base configuration ([`early`]): SB location into the IOMMU, the
//!    vendor's GNB table ([`tables::BASE_INIT`]), the NBIF requester IDs,
//!    the SMU and PSP BARs, the SYSHUB USB virtual channel;
//! 2. the IOMMU: its BAR in D0F2 and its table ([`tables::IOMMU`]);
//! 3. the IOAPIC: its BAR, features, bus number and ID;
//! 4. the DRAM tops (`NbioSetTopOfMemory`).
//!
//! The BARs go to the root bridge's non-PCI MMIO, in openSIL's order
//! ([`Bars::in_pool`]). The PCIe links (MPIO) come later.
use super::ioapic::{IOAPIC_FEATURES_ENABLE, IOAPIC_ID, IoapicFeatures, IoapicId};
use super::iohc::{
    self, IOAPIC_BAR, LowerTopOfDram2, NB_BUS_NUM_CNTL, NB_LOWER_TOP_OF_DRAM2,
    NB_TOP_OF_DRAM_SLOT1, NB_TOP_OF_DRAM3, NB_UPPER_TOP_OF_DRAM2, NbBusNumCntl, PSP_BAR, PspBar,
    SMU_BAR, SmuBar, TopOfDram, TopOfDram3, UpperTopOfDram2,
};
use super::iommu::{CAPABILITY, CAPABILITY_ID, CapHeader, L1_ZP, L2_SB_LOCATION, l1_sb_location};
use super::rs::NbifUpstream;
use crate::smn::{Smn, SmnReg};
use crate::table;
use fstart_pci::{ConfigRegionAccess, ConfigRegister, PciAddress};
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};
use tock_registers::register_bitfields;

#[rustfmt::skip]
pub mod tables;

/// One vendor table record; it applies when all bits of its property mask
/// are in the NBIO's property word ([`property`]).
pub type Record = table::Record<SmnReg, u32, u32>;

/// What the vendor tables test (AmdNbioPei: bit 0 iGPU disabled, bit 1
/// IOMMU disabled).
pub mod property {
    pub const ALWAYS: u32 = 0;
    pub const IGPU_DISABLED: u32 = 1 << 0;
    pub const IOMMU_DISABLED: u32 = 1 << 1;
}

register_bitfields![u32,
    /// The fuse openSIL and the vendor read for the iGPU (SMN 0x5D528).
    Fuse [
        GFX_DISABLED OFFSET(1) NUMBITS(1) []
    ],
    /// D0F2x04, the IOMMU's PCI command register.
    IommuCommand [
        BUS_MASTER OFFSET(2) NUMBITS(1) []
    ]
];

const FUSE: SmnReg<Fuse::Register> = SmnReg::new(0x0005_d528);
/// The NBIF bridges' upstream identity: NBIF0..2 behind device 8,
/// functions 1..3 (openSIL `NbioBaseInitPhx`).
const NBIF_UPSTREAM: [(SmnReg<NbifUpstream::Register>, u32); 3] = [
    (SmnReg::new(0x1013_101c), 1),
    (SmnReg::new(0x1013_121c), 2),
    (SmnReg::new(0x1013_141c), 3),
];
const NBIF_UPSTREAM_DEVICE: u32 = 8;
/// SYSHUB USB select: USB0..2 on virtual channel 5 (openSIL for Phoenix 2
/// and Hawk Point 2, the vendor's PCD 0x41328 default on every part).
const SYSHUB_USB_SELECT: SmnReg = SmnReg::new(0x0141_1034);
const SYSHUB_USB_VC5: u32 = 0xf;
/// The PSP's second 1 MiB window (CCP, `0x13B102D8`), laid out as
/// [`PSP_BAR`].
pub const CCP_BAR: iohc::Bar<PspBar::Register> =
    iohc::Bar::new(0x13b1_02d8, PspBar::BASE, PspBar::ENABLE);
/// D0F2's command register; its IOMMU capability at [`CAPABILITY`].
const IOMMU_COMMAND: u16 = 0x04;

/// Where the NBIO's own blocks decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bars {
    /// SMU, 1 MiB.
    pub smu: u32,
    /// PSP CCP window, 1 MiB.
    pub ccp: u32,
    /// PSP mailbox window, 1 MiB.
    pub psp: u32,
    /// IOMMU, 512 KiB.
    pub iommu: u32,
    /// IOAPIC.
    pub ioapic: u32,
}

impl Bars {
    /// What openSIL's resource manager hands out from the bottom of a
    /// root bridge's non-PCI pool `[base, base + size)`, in the order its
    /// NBIO init asks: the SMU, the PSP's two windows, the IOMMU, then the
    /// IOAPIC (64 KiB aligned). On the FW16 unit that is 0xFD00_0000,
    /// 0xFD10_0000, 0xFD20_0000, 0xFD30_0000 and 0xFD38_0000. `None` if
    /// the pool isn't 1 MiB aligned, below 4 GiB or large enough.
    pub fn in_pool(base: u64, size: u64) -> Option<Self> {
        const MIB: u32 = 1 << 20;
        const NEEDED: u64 = 3 * MIB as u64 + (512 << 10) + (64 << 10);
        let base = u32::try_from(base).ok()?;
        if base % MIB != 0 || size < NEEDED || u64::from(base) + size > 1 << 32 {
            return None;
        }
        Some(Self {
            smu: base,
            ccp: base + MIB,
            psp: base + 2 * MIB,
            iommu: base + 3 * MIB,
            ioapic: base + 3 * MIB + (512 << 10),
        })
    }
}

/// A board's NBIO choices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Decode and enable the IOMMU; off, D0F2 is hidden.
    pub iommu: bool,
    /// The NBIO IOAPIC's ID (the FCH's is 0).
    pub ioapic_id: u8,
}

/// Why the early init stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// A PSP window was locked at another address (its low half).
    PspLocked(u32),
    /// D0F2 has no IOMMU capability.
    NoIommu,
}

/// The DRAM tops, from MSR TOP_MEM and TOP_MEM2 if SYSCFG enables it.
pub type DramTops = iohc::DramTops;

/// The NBIO's property word: the iGPU fuse and the IOMMU choice.
fn properties<P: ConfigRegionAccess>(smn: &Smn<P>, config: &Config) -> u32 {
    let mut live = 0;
    if smn.reg(FUSE).is_set(Fuse::GFX_DISABLED) {
        live |= property::IGPU_DISABLED;
    }
    if !config.iommu {
        live |= property::IOMMU_DISABLED;
    }
    live
}

fn apply<P: ConfigRegionAccess>(smn: &Smn<P>, table: &[Record], live: u32) {
    table::apply_when(
        table.iter().copied(),
        |&mask| live & mask == mask,
        |reg: SmnReg| smn.reg(reg),
    );
}

/// A PSP window at `base` unless the PSP's own setup decoded it already:
/// enabled and locked (openSIL `NonPciPspBarInit`). Where it decodes.
fn map_psp_window<P: ConfigRegionAccess>(
    smn: &Smn<P>,
    bar: &iohc::Bar<PspBar::Register>,
    base: u32,
) -> Result<u32, Error> {
    if let Some(decoded) = bar.base_below_4g(smn) {
        return Ok(decoded);
    }
    let low = smn.reg(bar.low).extract();
    if low.is_set(PspBar::LOCK) {
        return Err(Error::PspLocked(low.get()));
    }
    smn.reg(bar.high).set(0);
    smn.reg(bar.low).write(iohc::psp_bar(base));
    Ok(base)
}

/// The base configuration, IOMMU, IOAPIC and DRAM tops of the NBIO behind
/// `smn` (bus 0, configuration space `pci`), its blocks at `bars`. Returns
/// where they decode: a PSP window the PSP decoded already stays.
pub fn early<P: ConfigRegionAccess + Clone>(
    smn: &Smn<P>,
    pci: &P,
    config: &Config,
    bars: Bars,
    tops: DramTops,
) -> Result<Bars, Error> {
    let live = properties(smn, config);
    let bus = smn.bus();

    // Base configuration (NbioBaseConfigurationPhx).
    let sb = smn.reg(iohc::SB_LOCATION).get();
    smn.reg(l1_sb_location(L1_ZP[1])).set(sb);
    smn.reg(L2_SB_LOCATION).set(sb);
    apply(smn, tables::BASE_INIT, live);
    for (reg, function) in NBIF_UPSTREAM {
        smn.reg(reg).modify(
            NbifUpstream::BUS.val(bus.into())
                + NbifUpstream::DEVICE.val(NBIF_UPSTREAM_DEVICE)
                + NbifUpstream::FUNCTION.val(function),
        );
    }
    SMU_BAR.map(smn, bars.smu);
    smn.reg(SMU_BAR.low).modify(SmuBar::LOCK::SET);
    let ccp = map_psp_window(smn, &CCP_BAR, bars.ccp)?;
    let psp = map_psp_window(smn, &PSP_BAR, bars.psp)?;
    smn.reg(SYSHUB_USB_SELECT).set(SYSHUB_USB_VC5);

    // IOMMU (NbioIommuInit): the BAR in D0F2's capability, then its table.
    let d0f2 = PciAddress::new(0, bus, 0, 2);
    // SAFETY: the IOMMU function's capability and command registers; the
    // BSP owns them during the silicon init.
    let iommu = |offset: u16| unsafe { ConfigRegister::<_, ()>::new(pci.clone(), d0f2, offset) };
    if config.iommu {
        // SAFETY: as above.
        let header =
            unsafe { ConfigRegister::<_, CapHeader::Register>::new(pci.clone(), d0f2, CAPABILITY) };
        if header.read(CapHeader::ID) != CAPABILITY_ID {
            return Err(Error::NoIommu);
        }
        iommu(CAPABILITY + super::iommu::cap::BAR_HIGH).set(0);
        iommu(CAPABILITY + super::iommu::cap::BAR_LOW).set(bars.iommu | 1);
    }
    apply(smn, tables::IOMMU, live);
    if config.iommu {
        // SAFETY: as above.
        unsafe {
            ConfigRegister::<_, IommuCommand::Register>::new(pci.clone(), d0f2, IOMMU_COMMAND)
        }
        .modify(IommuCommand::BUS_MASTER::SET);
    }

    // IOAPIC (NbioIoApicMmioAddressPhx, NbioIoApicPreDefIdPhx).
    IOAPIC_BAR.map(smn, bars.ioapic);
    smn.reg(IOAPIC_FEATURES_ENABLE)
        .modify(IoapicFeatures::ID_EXT::SET + IoapicFeatures::FCH::SET);
    smn.reg(NB_BUS_NUM_CNTL)
        .write(NbBusNumCntl::BUS.val(bus.into()) + NbBusNumCntl::LAT_MODE::SET);
    smn.reg(IOAPIC_ID)
        .write(IoapicId::ID.val(config.ioapic_id.into()));

    // SAFETY: D0F0x90 of the host bridge, BSP only.
    let slot1 = unsafe {
        ConfigRegister::<_, TopOfDram::Register>::new(
            pci.clone(),
            PciAddress::new(0, bus, 0, 0),
            NB_TOP_OF_DRAM_SLOT1,
        )
    };
    set_tops(smn, &slot1, tops);
    Ok(Bars { ccp, psp, ..bars })
}

/// `NbioSetTopOfMemory`: TOM into D0F0x90, TOM2 below 1 TiB, above it TOM2
/// up to the HyperTransport hole and TOM3 for the rest.
fn set_tops<P: ConfigRegionAccess>(
    smn: &Smn<P>,
    slot1: &impl ReadWriteable<T = u32, R = TopOfDram::Register>,
    tops: DramTops,
) {
    const TIB: u64 = 1 << 40;
    const HT_HOLE: u64 = 0xfd_0000_0000;
    slot1.modify(TopOfDram::TOM.val((tops.tom >> 23) as u32));
    let (tom2, tom3) = match tops.tom2 {
        Some(tom2) if tom2 & 0xffff_ffc0_0000 > TIB => {
            (HT_HOLE, Some(((tom2 - 1) & 0xf_ffff_ffc0_0000) >> 22))
        }
        Some(tom2) => (tom2 & 0x1ff_ff80_0000, None),
        None => (0, None),
    };
    if tom2 != 0 {
        smn.reg(NB_UPPER_TOP_OF_DRAM2)
            .modify(UpperTopOfDram2::TOM2.val((tom2 >> 32) as u32 & 0xff));
        smn.reg(NB_LOWER_TOP_OF_DRAM2).write(
            LowerTopOfDram2::TOM2.val((tom2 >> 23) as u32 & 0x1ff) + LowerTopOfDram2::ENABLE::SET,
        );
    }
    smn.reg(NB_TOP_OF_DRAM3).write(match tom3 {
        Some(limit) => TopOfDram3::LIMIT.val(limit as u32) + TopOfDram3::ENABLE::SET,
        None => TopOfDram3::LIMIT.val(0),
    });
}
