// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Phoenix die's NBIO: one IOHC on bus 0 with the IOHC0
//! register addresses ([`super::iohc`]), its early init before PCI
//! enumeration, in the vendor firmware's order:
//!
//! 1. the base configuration ([`early`]): SB location into the IOMMU, the
//!    vendor's GNB table (`tables::BASE_INIT`), the NBIF requester IDs,
//!    the SMU and PSP BARs, the SYSHUB USB virtual channel;
//! 2. the IOMMU: its BAR in D0F2 and its table (`tables::IOMMU`);
//! 3. the IOAPIC: its BAR, features, bus number and ID;
//! 4. the DRAM tops.
//!
//! The BARs go to the root bridge's non-PCI MMIO ([`Bars::in_pool`]). The
//! PCIe links (MPIO) come later.
use super::ioapic::{IOAPIC_FEATURES_ENABLE, IOAPIC_ID, IoapicFeatures, IoapicId};
use super::iohc::{
    self, IOAPIC_BAR, NB_BUS_NUM_CNTL, NbBusNumCntl, PSP_BAR, PspBar, SMU_BAR, SmuBar,
};
use super::iommu::{self, L1_ZP, L2_SB_LOCATION, l1_sb_location};
use super::rs::NbifUpstream;
use crate::smn::{Smn, SmnReg};
use crate::table;
use crate::window::Window;
use fstart_pci::{ConfigRegionAccess, EcamDevice, PCI_COMMAND, PCI_COMMAND_BITS};
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};
use tock_registers::register_bitfields;

#[rustfmt::skip]
mod tables;

/// One vendor table record; it applies when all bits of its property mask
/// are in the NBIO's property word ([`property`]).
type Record = table::Record<SmnReg, u32, u32>;

/// What the vendor tables test: bit 0 iGPU disabled, bit 1 IOMMU disabled.
mod property {
    pub const ALWAYS: u32 = 0;
    pub const IGPU_DISABLED: u32 = 1 << 0;
    pub const IOMMU_DISABLED: u32 = 1 << 1;
}

register_bitfields![u32,
    /// SMN 0x5D528, 32 bits: the fuse that says whether the die has its GPU.
    Fuse [
        GFX_DISABLED OFFSET(1) NUMBITS(1) []
    ],
    /// `NBIFMMx10131000` (+0x200 per port 0..2), 32-bit NBIF port strap 0.
    NbifPortStrap0 [
        ACS_EN OFFSET(2) NUMBITS(1) []
    ],
    /// `NBIFMMx10131014` (+0x200 per port 0..2), 32-bit NBIF port ACS capability strap.
    NbifPortAcsStrap [
        SOURCE_VALIDATION OFFSET(23) NUMBITS(1) [],
        TRANSLATION_BLOCKING OFFSET(24) NUMBITS(1) [],
        P2P_REQUEST_REDIRECT OFFSET(25) NUMBITS(1) [],
        P2P_COMPLETION_REDIRECT OFFSET(26) NUMBITS(1) [],
        UPSTREAM_FORWARDING OFFSET(27) NUMBITS(1) [],
        DIRECT_TRANSLATED_P2P OFFSET(29) NUMBITS(1) []
    ],
    /// `NBIFMMx10134008` / `10135008` / `10135208` / `10136008` / `10136608`, 32-bit NBIF function strap 2.
    NbifFuncStrap2 [
        NO_SOFT_RST OFFSET(7) NUMBITS(1) [],
        ACS_EXT_CAP_EN OFFSET(16) NUMBITS(1) [],
        ACS_EN OFFSET(17) NUMBITS(1) [],
        DEV_CLASS OFFSET(24) NUMBITS(3) [],
        ACS_MULTI_FUNC OFFSET(28) NUMBITS(1) []
    ],
    /// `IOHC::IOHC_PGMST_CNTL` (`0x13b1_0340`) and `IOAGR::IOAGR_PGMST_CNTL` (`0x15b0_0080`), 32 bits.
    PgmstCntl [
        CFG_PG_EN OFFSET(8) NUMBITS(1) []
    ],
    /// `IOHC::IOHC_PGSLV_CNTL` (`0x13b1_0348`), 32 bits.
    IohcPgslvCntl [
        CFG_PG_EN OFFSET(0) NUMBITS(2) []
    ],
    /// `IOAGR::IOAGR_PGSLV_CNTL` (`0x15b0_0090`), 32 bits.
    IoagrPgslvCntl [
        CFG_PG_EN OFFSET(0) NUMBITS(1) []
    ],
    /// `IOHC::PCIE_VDM_NODE_CTRL4` (`0x13b1_0190`), 32 bits.
    PcieVdmNodeCtrl4 [
        BUS_RANGE_BASE OFFSET(0) NUMBITS(8) [],
        BUS_RANGE_LIMIT OFFSET(8) NUMBITS(8) [],
        SYSTEM_FABRIC_ID OFFSET(16) NUMBITS(12) [],
        NODE_PRESENT OFFSET(31) NUMBITS(1) []
    ],
    /// `PCIE::CORR_ERR_MASK` (`0x1130_0164` / `0x1140_0164`), 32 bits.
    CorrErrMask [
        BAD_DLLP OFFSET(7) NUMBITS(1) []
    ],
    /// `PCIEPORT::PCIEP_HPGI` (`0x1134_0368` / `0x1144_0368`), 32 bits.
    PciepHpgi [
        HPGI_HOOK OFFSET(7) NUMBITS(1) []
    ]
];

const IOHC_PGMST_CNTL: SmnReg<PgmstCntl::Register> = SmnReg::new(0x13b1_0340);
const IOAGR_PGMST_CNTL: SmnReg<PgmstCntl::Register> = SmnReg::new(0x15b0_0080);
const IOHC_PGSLV_CNTL: SmnReg<IohcPgslvCntl::Register> = SmnReg::new(0x13b1_0348);
const IOAGR_PGSLV_CNTL: SmnReg<IoagrPgslvCntl::Register> = SmnReg::new(0x15b0_0090);
const PCIE_VDM_NODE_CTRL4: SmnReg<PcieVdmNodeCtrl4::Register> = SmnReg::new(0x13b1_0190);

/// Enable IOHC and IOAGR power gating, which the vendor firmware does
/// when the OS switches to ACPI mode.
pub fn enable_iohc_power_gating(smn: &impl crate::smn::SmnAccess) {
    smn.reg(IOHC_PGMST_CNTL).modify(PgmstCntl::CFG_PG_EN::SET);
    smn.reg(IOAGR_PGMST_CNTL).modify(PgmstCntl::CFG_PG_EN::SET);
    smn.reg(IOHC_PGSLV_CNTL)
        .modify(IohcPgslvCntl::CFG_PG_EN.val(1));
    smn.reg(IOAGR_PGSLV_CNTL)
        .modify(IoagrPgslvCntl::CFG_PG_EN::SET);
}

const FUSE: SmnReg<Fuse::Register> = SmnReg::new(0x0005_d528);
/// The NBIF bridges' upstream identity: NBIF0..2 behind device 8,
/// functions 1..3.
const NBIF_UPSTREAM: [(SmnReg<NbifUpstream::Register>, u32); 3] = [
    (SmnReg::new(0x1013_101c), 1),
    (SmnReg::new(0x1013_121c), 2),
    (SmnReg::new(0x1013_141c), 3),
];
const NBIF_UPSTREAM_DEVICE: u32 = 8;
/// NBIF0 Dev0 Func7 (MP2 / Sensor Fusion Hub) function strap 0 (`NBIFMMx10134E00`).
const NBIF0_MP2_STRAP0: SmnReg<super::nbif::FUNC_STRAP0::Register> = SmnReg::new(0x1013_4e00);
/// SYSHUB USB select: USB0..2 on virtual channel 5, the vendor firmware's
/// setting on every part.
const SYSHUB_USB_SELECT: SmnReg = SmnReg::new(0x0141_1034);
const SYSHUB_USB_VC5: u32 = 0xf;
/// The PSP's second 1 MiB window (CCP, `0x13B102D8`), laid out as
/// [`PSP_BAR`].
pub const CCP_BAR: iohc::Bar<PspBar::Register> =
    iohc::Bar::new(0x13b1_02d8, PspBar::BASE, PspBar::ENABLE);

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
    /// The blocks from the bottom of a root bridge's non-PCI pool
    /// `[base, base + size)`: the SMU, the PSP's two windows, the IOMMU,
    /// then the IOAPIC (64 KiB aligned). In a pool at 0xFD00_0000 that is
    /// 0xFD00_0000, 0xFD10_0000, 0xFD20_0000, 0xFD30_0000 and
    /// 0xFD38_0000. `None` if the pool isn't 1 MiB aligned, below 4 GiB or
    /// large enough.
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
    /// Expose NBIF0 Dev0 Func7 (MP2 / Sensor Fusion Hub). Must stay off when
    /// PSP SoftFuse bit 29 disables MP2 firmware loading, otherwise the OS
    /// `amd_sfh` driver hangs on suspend waiting for MP2 firmware.
    pub mp2: bool,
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

/// Expose PCIe ACS extended capabilities on NBIF0..2 root ports and internal
/// functions so the OS places each internal device in its own IOMMU group.
fn enable_nbif_acs<P: ConfigRegionAccess>(smn: &Smn<P>) {
    for port in 0..3u32 {
        smn.reg(SmnReg::<NbifPortStrap0::Register>::new(
            0x1013_1000 + port * 0x200,
        ))
        .modify(NbifPortStrap0::ACS_EN::SET);
        smn.reg(SmnReg::<NbifPortAcsStrap::Register>::new(
            0x1013_1014 + port * 0x200,
        ))
        .modify(
            NbifPortAcsStrap::SOURCE_VALIDATION::SET
                + NbifPortAcsStrap::TRANSLATION_BLOCKING::SET
                + NbifPortAcsStrap::P2P_REQUEST_REDIRECT::SET
                + NbifPortAcsStrap::P2P_COMPLETION_REDIRECT::SET
                + NbifPortAcsStrap::UPSTREAM_FORWARDING::SET
                + NbifPortAcsStrap::DIRECT_TRANSLATED_P2P::SET,
        );
    }
    for func in 0..8u32 {
        smn.reg(SmnReg::<NbifFuncStrap2::Register>::new(
            0x1013_4008 + func * 0x200,
        ))
        .modify(NbifFuncStrap2::ACS_EN::SET);
    }
    smn.reg(SmnReg::<NbifFuncStrap2::Register>::new(0x1013_5008))
        .modify(NbifFuncStrap2::ACS_EN::SET);
    smn.reg(SmnReg::<NbifFuncStrap2::Register>::new(0x1013_5208))
        .modify(
            NbifFuncStrap2::ACS_EXT_CAP_EN::SET
                + NbifFuncStrap2::ACS_EN::SET
                + NbifFuncStrap2::DEV_CLASS.val(4)
                + NbifFuncStrap2::ACS_MULTI_FUNC::SET,
        );
    smn.reg(SmnReg::<NbifFuncStrap2::Register>::new(0x1013_6008))
        .modify(NbifFuncStrap2::ACS_EN::SET);
    for func in 0..4u32 {
        smn.reg(SmnReg::<NbifFuncStrap2::Register>::new(
            0x1013_6608 + func * 0x200,
        ))
        .modify(NbifFuncStrap2::ACS_EN::SET + NbifFuncStrap2::NO_SOFT_RST::CLEAR);
    }
}

/// The clock and power gating of the two USB4 routers' PCIe cores, as the
/// vendor firmware sets it after the ACS straps. Bits without known
/// meaning stay raw (see [`crate::table`]).
const USB4_GATING: [Record; 8] = [
    table::rmw(SmnReg::new(0x1134_0388), 0x0000_001f, 0).when(property::ALWAYS),
    table::rmw(SmnReg::new(0x1144_0388), 0x0000_001f, 0).when(property::ALWAYS),
    table::rmw(SmnReg::new(0x1134_0318), 0x0800_0000, 0x0800_0000).when(property::ALWAYS),
    table::rmw(SmnReg::new(0x1144_0318), 0x0800_0000, 0x0800_0000).when(property::ALWAYS),
    table::rmw(SmnReg::new(0x1138_0460), 0xc720_01ff, 0x8720_01ff).when(property::ALWAYS),
    table::rmw(SmnReg::new(0x1148_0460), 0xc720_01ff, 0x8720_01ff).when(property::ALWAYS),
    table::rmw(SmnReg::new(0x1138_04c0), 0x0000_0100, 0).when(property::ALWAYS),
    table::rmw(SmnReg::new(0x1148_04c0), 0x0000_0100, 0).when(property::ALWAYS),
];

/// Late configuration for the two USB4 PCIe tunneling cores (PCIE2/PCIE3),
/// run after PCI enumeration so `HwInit` registers stay writable during
/// enumeration and lock last.
pub fn usb4_pcie_late<P: ConfigRegionAccess>(smn: &Smn<P>) {
    use super::pcie::{self, Cntl, LcCntl, PCIE_PORTS_PER_CORE};
    for core in [2usize, 3usize] {
        let port = core * PCIE_PORTS_PER_CORE;
        // The extracted PEI table duplicated 0x1134_0280; fw16/k11
        // AmdNbioDxe and openSIL set LC_L1_IMMEDIATE_ACK on both cores.
        smn.reg(pcie::lc_cntl(port))
            .modify(LcCntl::LC_L1_IMMEDIATE_ACK::SET + LcCntl::LC_PMI_TO_L1_DIS::CLEAR);
        smn.reg(SmnReg::<CorrErrMask::Register>::new(pcie::config_raw(
            port, 0x164,
        )))
        .modify(CorrErrMask::BAD_DLLP::SET);
        smn.reg(SmnReg::<PciepHpgi::Register>::new(pcie::port_raw(
            port, 0x368,
        )))
        .modify(PciepHpgi::HPGI_HOOK::SET);
        smn.reg(pcie::cntl(core)).modify(Cntl::HWINIT_WR_LOCK::SET);
    }
}

/// The base configuration, IOMMU, IOAPIC and DRAM tops of the NBIO behind
/// `smn` (bus 0, configuration space `pci`), its blocks at `bars`. Returns
/// where they decode: a PSP window the PSP decoded already stays.
pub fn early<P: ConfigRegionAccess>(
    smn: &Smn<P>,
    pci: &P,
    config: &Config,
    bars: Bars,
    tops: DramTops,
) -> Result<Bars, Error> {
    let live = properties(smn, config);
    let bus = smn.bus();

    // Base configuration.
    let sb = smn.reg(iohc::SB_LOCATION).get();
    smn.reg(l1_sb_location(L1_ZP[1])).set(sb);
    smn.reg(L2_SB_LOCATION).set(sb);
    apply(smn, tables::BASE_INIT, live);
    if !config.mp2 {
        smn.reg(NBIF0_MP2_STRAP0)
            .modify(super::nbif::FUNC_STRAP0::EXIST::CLEAR);
    }
    for (reg, function) in NBIF_UPSTREAM {
        smn.reg(reg).modify(
            NbifUpstream::BUS.val(bus.into())
                + NbifUpstream::DEVICE.val(NBIF_UPSTREAM_DEVICE)
                + NbifUpstream::FUNCTION.val(function),
        );
    }
    enable_nbif_acs(smn);
    apply(smn, &USB4_GATING, live);
    // The IOHC's own VDM node entry: buses 0 to 0xff, fabric ID 0x12
    // (`0x0012_ff00`, as the vendor firmware writes it).
    smn.reg(PCIE_VDM_NODE_CTRL4).write(
        PcieVdmNodeCtrl4::BUS_RANGE_BASE.val(0)
            + PcieVdmNodeCtrl4::BUS_RANGE_LIMIT.val(0xff)
            + PcieVdmNodeCtrl4::SYSTEM_FABRIC_ID.val(0x12)
            + PcieVdmNodeCtrl4::NODE_PRESENT::CLEAR,
    );
    SMU_BAR.map(smn, bars.smu);
    smn.reg(SMU_BAR.low).modify(SmuBar::LOCK::SET);
    let ccp = CCP_BAR
        .map_or_keep(smn, bars.ccp)
        .map_err(Error::PspLocked)?;
    let psp = PSP_BAR
        .map_or_keep(smn, bars.psp)
        .map_err(Error::PspLocked)?;
    smn.reg(SYSHUB_USB_SELECT).set(SYSHUB_USB_VC5);

    // IOMMU: the BAR in D0F2's capability, then its table.
    // SAFETY: the IOMMU function's capability and command registers; the
    // BSP owns them during the silicon init.
    let iommu = unsafe { iommu::Capability::on_bus(pci, smn.segment(), bus) };
    if config.iommu {
        // The address and the enable bit in one write of the low dword.
        let base = iommu::Base::new(bars.iommu.into()).ok_or(Error::NoIommu)?;
        if !iommu.map(base, iommu::Enable::WithAddress) {
            return Err(Error::NoIommu);
        }
    }
    apply(smn, tables::IOMMU, live);
    if config.iommu {
        // D0F2's command word alone: the status word above it has bits
        // that a 1 written back clears.
        EcamDevice::new_address(fstart_pci::address(
            smn.segment(),
            bus,
            fstart_pci::devfn(0, 2),
        ))
        .reg::<u16, PCI_COMMAND_BITS::Register>(PCI_COMMAND.into())
        .modify(PCI_COMMAND_BITS::BUS_MASTER::SET);
    }

    // IOAPIC: its BAR, features, bus number and ID.
    IOAPIC_BAR.map(smn, bars.ioapic);
    smn.reg(IOAPIC_FEATURES_ENABLE)
        .modify(IoapicFeatures::ID_EXT::SET + IoapicFeatures::FCH::SET);
    smn.reg(NB_BUS_NUM_CNTL)
        .write(NbBusNumCntl::BUS.val(bus.into()) + NbBusNumCntl::LAT_MODE::SET);
    smn.reg(IOAPIC_ID)
        .write(IoapicId::ID.val(config.ioapic_id.into()));

    // SAFETY: D0F0x90 of the host bridge, BSP only.
    let slot1 = unsafe { iohc::top_of_dram_slot1(pci, smn.root()) };
    iohc::set_tom(smn, &slot1, tops, iohc::TopStyle::Tom3FromHole);
    Ok(Bars { ccp, psp, ..bars })
}

/// The IOMMU of root bus `segment:bus` as D0F2's own configuration space
/// has it, for the IVRS: `None` if D0F2 has no IOMMU capability, its BAR
/// isn't enabled or its MMIO window doesn't decode.
///
/// # Safety
/// The caller owns D0F2's IOMMU capability registers, and an enabled BAR's
/// MMIO window is identity mapped and uncached.
pub unsafe fn read_iommu<P: ConfigRegionAccess>(
    pci: &P,
    segment: u16,
    bus: u8,
) -> Option<iommu::Iommu> {
    use fstart_log::Hex;
    // SAFETY: the caller owns the capability's registers.
    let capability = unsafe { iommu::Capability::on_bus(pci, segment, bus) };
    let iommu::Bar::Enabled(base) = capability.bar() else {
        return None;
    };
    // SAFETY: the window an enabled BAR decodes, per the caller.
    match unsafe { capability.capture(base, iommu::Width::Qword) } {
        Ok(iommu) => {
            fstart_log::debug!(
                "IOMMU bus {}: capability {} EFR {}",
                bus,
                Hex(iommu.capability.into()),
                Hex(iommu.efr)
            );
            Some(iommu)
        }
        Err(iommu::Missing::Window { .. }) => {
            fstart_log::error!(
                "IOMMU bus {}: MMIO at {} doesn't decode",
                bus,
                Hex(base.get())
            );
            None
        }
        Err(iommu::Missing::Capability) => None,
    }
}
