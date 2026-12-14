// SPDX-License-Identifier: MIT OR Apache-2.0
//! Brh IOHC interrupt, BAR, and NBIF routing. Register layout and policy
//! from openSIL `turin_poc` (`NbioIoApic.c`, `NbioNbifInit.c`,
//! `NbioNbifBrhTbl.h`) and MSI S4056 V241 `AmdNbioPei`.
use super::{
    ioapic::{BridgeRouting, IoapicFeatures, IoapicId, Route},
    iohc::{self, IoapicBar},
    iommu,
    nbif::{self, FUNC_STRAP0},
};
use crate::smn::{SmnAccess, SmnReg};
use fstart_pci::{EcamDevice, PciAddress};
use tock_registers::{
    interfaces::{ReadWriteable, Readable, Writeable},
    register_bitfields,
};

register_bitfields![u32,
    /// NBIF upstream Requester ID and port number (`0x1013_101c` / `0x1013_121c`,
    /// 32-bit; NBIF2 mirror at `+0x40_0000`).
    NbifUpstream [
        PORT_NUMBER OFFSET(0) NUMBITS(8) [],
        BUS OFFSET(16) NUMBITS(8) [],
        DEVICE OFFSET(24) NUMBITS(5) [],
        FUNCTION OFFSET(29) NUMBITS(3) []
    ],
    /// NBIF function strap 2 (`0x1013_4808`, 32-bit): AER capability enable.
    NbifFunctionStrap2 [
        AER_EN OFFSET(16) NUMBITS(1) []
    ],
    /// NBIF function strap 3 (`0x1013_480c`, 32-bit): endpoint enable strap.
    NbifFunctionStrap3 [
        ENDPOINT_EN OFFSET(30) NUMBITS(1) []
    ],
    /// NBIFMM::INTR_LINE_ENABLE (`0x1013_a008`, 32-bit): one bit per endpoint
    /// function (bits 0..7 = Dev0 F0..F7, bits 8..15 = Dev1 F0..F7).
    NbifIntrLineEnable [
        DEV0 OFFSET(0) NUMBITS(8) [],
        DEV1 OFFSET(8) NUMBITS(8) []
    ],
    /// NBIF GMI pool credit allocation (`0x1013_a308` / `0x1013_a30c`, 32-bit).
    NbifPoolCred [
        POOL_MID OFFSET(16) NUMBITS(4) [],
        POOL_HIGH OFFSET(20) NUMBITS(4) []
    ],
    /// NBIF DMA arbitration weight (`0x1013_a124` / `0x1013_a128`, 32-bit).
    NbifDmaArb [
        W0 OFFSET(0) NUMBITS(8) [],
        W1 OFFSET(8) NUMBITS(8) [],
        W2 OFFSET(16) NUMBITS(8) [],
        W3 OFFSET(24) NUMBITS(8) []
    ],
    /// IOMMU L2 interrupt pin (`0x13f0_007c`, 32-bit).
    IommuInterrupt [
        PIN OFFSET(0) NUMBITS(3) []
    ],
    /// IOMMU D0F2x50 misc (`0x13f0_0050`, 32-bit).
    IommuMisc [
        HT_ATS_RESERVED OFFSET(22) NUMBITS(1) []
    ],
    /// IOMMU L1 control 4 (`L1 + 0x00c8`, 32-bit).
    L1Control4 [
        MULTIPLE_ATS OFFSET(0) NUMBITS(1) [],
        TIMEOUT_EXTEND OFFSET(2) NUMBITS(1) []
    ],
    /// IOMMU L1 misc (`L1 + 0x001c`, 32-bit).
    L1Misc [
        FORCE_INVALID_FILTER OFFSET(6) NUMBITS(1) [],
        DISABLE_4K_WAIT OFFSET(12) NUMBITS(1) [],
        ENABLE_NW OFFSET(17) NUMBITS(1) []
    ],
    /// IOMMU L1 feature control (`L1 + 0x009c`, 32-bit).
    L1Feature [
        PMR_LOCK OFFSET(1) NUMBITS(1) [],
        EXE_LOCK OFFSET(2) NUMBITS(1) []
    ],
    /// IOMMU L1 control 2 (`L1 + 0x0038`, 32-bit).
    L1Control2 [
        RESPONSE_MODE OFFSET(24) NUMBITS(3) [],
        NONCONSUMED_ERROR OFFSET(27) NUMBITS(1) [],
        CONSUMED_ERROR OFFSET(28) NUMBITS(1) []
    ],
    /// IOMMU L1 SDP clock-request control (`L1 + 0x00d4`, 32-bit).
    L1SdpClkreq [
        ALL OFFSET(0) NUMBITS(5) []
    ],
    /// IOMMU L1 SDP DMA data credit mode (`L1 + 0x010c`, 32-bit).
    L1CreditMode [
        RELOCATE OFFSET(31) NUMBITS(1) []
    ],
    /// IOAGR L1 VC1/VC7 credit allocation (`0x1530_0118` / `0x1530_0120`, 32-bit).
    IoagrCredit [
        VC1 OFFSET(8) NUMBITS(8) [],
        VC7 OFFSET(24) NUMBITS(8) []
    ],
    /// IOAGR L1 read credit allocation (`0x1530_0124`, 32-bit).
    IoagrReadCredit [
        VC4 OFFSET(16) NUMBITS(4) []
    ],
    /// IOAGR L1 write credit allocation (`0x1530_0128`, 32-bit).
    IoagrWriteCredit [
        VC4 OFFSET(16) NUMBITS(4) [],
        VC6 OFFSET(24) NUMBITS(4) []
    ],
    /// IOMMU L1 non-SNP default policy (`L1 + 0x0288`, 32-bit).
    L1NonSnp [
        DEFAULT_POLICY OFFSET(0) NUMBITS(9) [],
        ENABLE OFFSET(30) NUMBITS(1) []
    ],
    /// IOMMU L1 SDP max credit (`L1 + 0x4018`, 32-bit).
    L1SdpMaxCred [
        LIMIT OFFSET(5) NUMBITS(3) []
    ],
    /// IOMMU L1 clock control (`L1 + 0x00cc`, 32-bit).
    L1Clock [
        DMA OFFSET(4) NUMBITS(1) [],
        CACHE OFFSET(5) NUMBITS(1) [],
        SLAVE OFFSET(6) NUMBITS(1) [],
        PERF OFFSET(8) NUMBITS(1) [],
        MEMORY OFFSET(9) NUMBITS(1) [],
        REG OFFSET(10) NUMBITS(1) [],
        HOSTREQ OFFSET(11) NUMBITS(1) [],
        DMARSP OFFSET(12) NUMBITS(1) [],
        HOSTRSP OFFSET(13) NUMBITS(1) [],
        SION OFFSET(14) NUMBITS(1) [],
        HYSTERESIS OFFSET(15) NUMBITS(8) [],
        L2 OFFSET(31) NUMBITS(1) []
    ],
    /// IOMMU L1 interrupt mask (`L1 + 0x0274`, 32-bit).
    L1IntrMask [
        MASK OFFSET(0) NUMBITS(17) []
    ],
    /// IOMMU L2 error rule lock (`0x13f0_1200` / `0x1570_00c0`, 32-bit).
    L2ErrorRule [
        LOCK OFFSET(0) NUMBITS(1) []
    ],
    /// IOMMU L2 supported page sizes (`0x1570_00d0` / `0x13f0_1250`, 32-bit).
    L2PageSize [
        GUEST OFFSET(0) NUMBITS(7) [],
        HOST OFFSET(8) NUMBITS(7) []
    ],
    /// IOMMU L2 control 5 (`0x13f0_1130`, 32-bit).
    L2Control5 [
        PARTIAL_GUEST OFFSET(12) NUMBITS(7) []
    ],
    /// IOMMU L2 debug 3 (`0x13f0_111c`, 32-bit).
    L2Debug3 [
        ATS_IW OFFSET(0) NUMBITS(1) [],
        MASK_NW OFFSET(1) NUMBITS(1) [],
        ATOMIC_FILTER OFFSET(2) NUMBITS(1) []
    ],
    /// IOMMU L2 command control (`0x13f0_1158`, 32-bit).
    L2Command [
        FLUSH_WAIT OFFSET(1) NUMBITS(1) [],
        FLUSH_INVALIDATE OFFSET(2) NUMBITS(1) []
    ],
    /// IOMMU L2 filter control (`0x13f0_114c` / `0x1570_0088`, 32-bit).
    L2Filter [
        BYPASS OFFSET(0) NUMBITS(1) []
    ],
    /// IOMMU L2 table walker control (`0x13f0_1150`, 32-bit).
    L2Walker [
        COHERENT OFFSET(6) NUMBITS(1) [],
        PREFETCH OFFSET(8) NUMBITS(1) [],
        RANGE OFFSET(12) NUMBITS(3) [],
        NESTED OFFSET(25) NUMBITS(1) []
    ],
    /// IOMMU EFR shadow 1 (`0x13f0_0084`, 32-bit).
    IommuEfrShadow1 [
        INVALIDATE_ALL OFFSET(19) NUMBITS(1) []
    ],
    /// IOMMU L2 credit control (`0x13f0_00e8` / `0x1570_4398`, 32-bit).
    L2Credit [
        ENABLE OFFSET(2) NUMBITS(1) []
    ],
    /// IOMMU L2 SDP clock-request control (`0x13f0_0308`, 32-bit).
    L2SdpClkreq [
        ALL OFFSET(0) NUMBITS(5) []
    ],
    /// IOMMU L2A timeout (`0x1570_0154`, 32-bit).
    L2aTimeout [
        LIMIT OFFSET(0) NUMBITS(28) []
    ],
    /// IOMMU L2A clock control (`0x1570_00cc`, 32-bit).
    L2ClockA [
        REG_DISABLE OFFSET(0) NUMBITS(1) [],
        DYNAMIC_DISABLE OFFSET(1) NUMBITS(1) [],
        CACHE_DISABLE OFFSET(2) NUMBITS(1) []
    ],
    /// IOMMU L2B clock control (`0x13f0_1240`, 32-bit).
    L2ClockB [
        REG_DISABLE OFFSET(0) NUMBITS(1) [],
        DYNAMIC_DISABLE OFFSET(1) NUMBITS(1) [],
        MISC_DISABLE OFFSET(2) NUMBITS(1) [],
        CACHE_DISABLE OFFSET(3) NUMBITS(1) []
    ]
];

register_bitfields![u8,
    /// Root D0F0x70, 8-bit. V241 75d046a4 loads the entire byte as the
    /// NBIO RB index, not an APOB or DF root ordinal.
    RootIndex [
        VALUE OFFSET(0) NUMBITS(8) []
    ]
];

/// Logical bridge index of the NBIF SATA bridge (7.2) in a large IOHC
/// (`0x13b3_1004 + 29 * 0x400 = 0x13b3_8404`).
const SATA_BRIDGE_LOGICAL: usize = 29;

/// Read the NBIO root-bridge index (`D0F0x70`) on a discovered root bus.
pub fn root_bridge_index(bus: u8) -> Option<u8> {
    root_bridge_index_at(0, bus)
}

pub fn root_bridge_index_at(segment: u16, bus: u8) -> Option<u8> {
    let host = EcamDevice::new_address(PciAddress::new(segment, bus, 0, 0));
    if host.vendor_id() != 0x1022 {
        return None;
    }
    let rb = RootIndex::VALUE.read(host.read8(0x70));
    (rb < 8).then_some(rb)
}

/// Both IOHC banks have the same register fields and local RB stride.
const fn bank(rb: u8, big: u32, small: u32) -> u32 {
    (if rb < 4 { big } else { small }) + ((rb & 3) as u32) * 0x10_0000
}

pub const fn ioapic_features(rb: u8) -> SmnReg<IoapicFeatures::Register> {
    SmnReg::new(bank(rb, 0x1430_0000, 0x1d80_0000))
}

/// Configure an IOHC's bus number and Southbridge location (openSIL
/// `NbioBaseConfigurationBrh`). Non-primary IOHCs must have `SB_LOCATION`
/// cleared to zero or unclaimed config reads (such as `D0F1`) forward to a
/// nonexistent Southbridge port and trigger a sync flood.
pub fn init_iohc(smn: &impl SmnAccess, rb: u8, bus: u8, primary: bool) -> bool {
    if rb >= 8 {
        return false;
    }
    let bus_num = SmnReg::<iohc::NbBusNumCntl::Register>::new(bank(
        rb,
        iohc::NB_BUS_NUM_CNTL.address(),
        0x1d41_0044,
    ));
    smn.reg(bus_num)
        .write(iohc::NbBusNumCntl::BUS.val(bus.into()) + iohc::NbBusNumCntl::LAT_MODE::SET);
    let sb_loc = SmnReg::<iohc::SbLocation::Register>::new(bank(
        rb,
        iohc::SB_LOCATION.address(),
        0x1d41_007c,
    ));
    if !primary {
        smn.reg(sb_loc).set(0);
    }
    if rb < 4 {
        let sb_val = if primary { 0x0004_0001 } else { 0 };
        let stride = u32::from(rb & 3) * 0x10_0000;
        smn.reg(iommu::l1_sb_location(iommu::L1_SSP[3]).offset(stride))
            .set(sb_val);
        smn.reg(iommu::L2_SB_LOCATION.offset(stride)).set(sb_val);
    }
    true
}

/// Configure a large RB's NBIF function visibility, upstream Requester ID
/// (7.1/7.2), interrupt line enables, pool credits, and USB EPF4 straps
/// (openSIL `NbioNbifInit`, V241 `AmdNbioPei`).
///
/// On a single-socket Brh, only RB 0 (IOHC0) and RB 3 (IOHC2) carry the
/// SMU-initialised xHCI and SATA endpoints; RB 1 and RB 2 hide their
/// unconnected xHCI/SATA functions so the OS does not probe phantom
/// controllers. RB 1 exposes the socket's PSP/CCP PCI function.
pub fn init_nbif(smn: &impl SmnAccess, rb: u8, bus: u8) {
    if rb >= 4 {
        return;
    }
    let stride = u32::from(rb) * 0x10_0000;
    let nbif_base = 0x1010_0000 + stride;
    let strap0 = |dev: u8, func: u8| {
        SmnReg::<FUNC_STRAP0::Register>::new(nbif_base + nbif::func_strap0(dev, func))
    };

    // Dummy F0 stays visible; hide unused NTB (F2/F3), ACP (F6), and AZ (F7).
    smn.reg(strap0(0, 0)).modify(FUNC_STRAP0::EXIST::SET);
    for func in [2, 3, 6, 7] {
        smn.reg(strap0(0, func)).modify(FUNC_STRAP0::EXIST::CLEAR);
    }
    // PSP/CCP (F5) is exposed only on RB 1.
    smn.reg(strap0(0, 5))
        .modify(FUNC_STRAP0::EXIST.val(u32::from(rb == 1)));

    if rb == 0 || rb == 3 {
        // Real FCH USB (F4) and SATA (Dev1 F0/F1) live on RB 0 and RB 3.
        let usb_strap0 = nbif_base + nbif::func_strap0(0, 4);
        smn.reg(SmnReg::<NbifFunctionStrap3::Register>::new(
            usb_strap0 + 0x0c,
        ))
        .modify(NbifFunctionStrap3::ENDPOINT_EN::SET);
        smn.reg(SmnReg::<NbifFunctionStrap2::Register>::new(
            usb_strap0 + 0x08,
        ))
        .modify(NbifFunctionStrap2::AER_EN::SET);
    } else {
        // Hide unconnected xHCI and SATA on RB 1 and RB 2, plus the
        // NBIF SATA bridge 7.2 itself (openSIL `NbifSATAHideBridgeTbl`:
        // 0x13C3_8404 on RB 1 and 0x13D3_8404 on RB 2).
        for (dev, func) in [(0, 4), (1, 0), (1, 1)] {
            smn.reg(strap0(dev, func)).modify(FUNC_STRAP0::EXIST::CLEAR);
        }
        smn.reg(iohc::iohc_bridge_cntl(SATA_BRIDGE_LOGICAL).offset(stride))
            .modify(
                iohc::IohcBridgeCntl::BRIDGE_DIS::SET
                    + iohc::IohcBridgeCntl::CFG_DIS::SET
                    + iohc::IohcBridgeCntl::CRS_ENABLE::SET,
            );
    }

    // Program the upstream bridge Requester IDs (Bus:07.1 and Bus:07.2).
    let up1 = NbifUpstream::BUS.val(bus.into())
        + NbifUpstream::DEVICE.val(7)
        + NbifUpstream::FUNCTION.val(1);
    let up2 = NbifUpstream::BUS.val(bus.into())
        + NbifUpstream::DEVICE.val(7)
        + NbifUpstream::FUNCTION.val(2);
    let port0 = SmnReg::<NbifUpstream::Register>::new(nbif_base + nbif::port_bus_strap(0));
    let port1 = SmnReg::<NbifUpstream::Register>::new(nbif_base + nbif::port_bus_strap(1));
    smn.reg(port0).modify(up1);
    smn.reg(port1).modify(up2);
    if rb == 0 || rb == 2 {
        smn.reg(port0.offset(0x40_0000)).modify(up1);
        smn.reg(port1.offset(0x40_0000)).modify(up2);
        smn.reg(port0).modify(NbifUpstream::PORT_NUMBER.val(0x71));
        smn.reg(port1).modify(NbifUpstream::PORT_NUMBER.val(0x72));
    }

    // Enable NBIF interrupt lines for Dev0 F0/F1/F4(xHCI)/F5(PSP) and Dev1 F0/F1(SATA).
    smn.reg(SmnReg::<NbifIntrLineEnable::Register>::new(
        nbif_base + nbif::INTR_LINE_EN,
    ))
    .modify(NbifIntrLineEnable::DEV0.val(0x33) + NbifIntrLineEnable::DEV1.val(0x03));

    // GMI pool credits (NbioNbif0PoolCredTbl / NbioNbif1PoolCredTbl).
    for offset in [0x3_a308, 0x3_a30c] {
        let reg = smn.reg(SmnReg::<NbifPoolCred::Register>::new(nbif_base + offset));
        if rb == 1 || rb == 3 {
            reg.modify(NbifPoolCred::POOL_HIGH.val(2) + NbifPoolCred::POOL_MID.val(0));
        } else {
            reg.modify(NbifPoolCred::POOL_HIGH.val(2));
        }
    }

    // DMA arbitration weights (NbioNbifDmaArbitrationTbl).
    let arb = NbifDmaArb::W0.val(4)
        + NbifDmaArb::W1.val(4)
        + NbifDmaArb::W2.val(4)
        + NbifDmaArb::W3.val(4);
    for offset in [0x3_a124, 0x3_a128] {
        smn.reg(SmnReg::<NbifDmaArb::Register>::new(nbif_base + offset))
            .write(arb);
    }
}

pub fn map_ioapic(smn: &impl SmnAccess, rb: u8, base: u32, id: u8, primary: bool) -> bool {
    if rb >= 8 || base == 0 || base & 0xffff != 0 {
        return false;
    }
    let features = smn.reg(ioapic_features(rb));
    if features.get() == u32::MAX {
        return false;
    }
    features.modify(
        IoapicFeatures::ID_EXT::SET
            + IoapicFeatures::FCH::SET
            + IoapicFeatures::SECONDARY.val(u32::from(!primary)),
    );
    let identity = SmnReg::new(bank(rb, 0x0280_1000, 0x1d00_1000));
    smn.reg(identity).write(IoapicId::ID.val(id.into()));
    let bar = iohc::Bar::new(
        bank(rb, iohc::IOAPIC_BAR.low.address(), 0x1d41_02f0),
        IoapicBar::ADDRESS,
        IoapicBar::ENABLE,
    );
    bar.map(smn, base);
    bar.base(smn) == Some(base.into())
}

/// The routes of a large IOHC's 20 routing registers (openSIL
/// `NbioIoapicIntrRoutingTbl`, `N0`-`N19`): the external ports in logical
/// bridge order, then [`nbif_routing`]'s.
const BIG_ROUTES: [(u8, u8, u8); 20] = [
    (0, 0, 0),
    (1, 0, 0),
    (2, 0, 0),
    (3, 0, 0),
    (4, 0, 0),
    (5, 0, 0),
    (6, 0, 0),
    (6, 2, 0),
    (5, 2, 0),
    (4, 2, 1),
    (3, 2, 1),
    (2, 2, 1),
    (1, 2, 1),
    (0, 2, 1),
    (0, 1, 1),
    (1, 1, 1),
    (2, 1, 1),
    (3, 1, 1),
    (4, 1, 2),
    (5, 1, 2),
];
const SMALL_ROUTES: [(u8, u8, u8); 9] = [
    (0, 0, 0),
    (1, 0, 0),
    (2, 0, 0),
    (3, 0, 0),
    (4, 0, 0),
    (5, 0, 0),
    (6, 0, 0),
    (6, 2, 0),
    (5, 2, 0),
];

/// The routing register of internal (NBIF) bridge 7.`function` of a large
/// IOHC: V241 AmdNbioDxe `CollectNbifPortInfo` (`00015cd8`) reads
/// `0x14300040 + 4 * (0x10 + function)` for 7.1 and 7.2, so they share
/// `N17`/`N18` with the hidden PCIe6 bridges
/// ([`crate::dxio::brh::ports::PCIE6`]). Its per-INTx pins rotate the same
/// way as the SP3 model's (`4 * group + (x - swizzle) mod 4`).
pub const fn nbif_routing(function: u8) -> u8 {
    0x10 + function
}

/// Program and read back a trained bridge's routing. The same returned
/// record is consumed by AML, so `_PRT` never assumes the Rs table.
pub fn route_interrupt(smn: &impl SmnAccess, rb: u8, logical: u8) -> Option<Route> {
    if rb >= 8 {
        return None;
    }
    let table: &[_] = if rb < 4 { &BIG_ROUTES } else { &SMALL_ROUTES };
    let &(group, swizzle, map) = table.get(usize::from(logical))?;
    let register = smn.reg(SmnReg::new(
        ioapic_features(rb).address() + 0x40 + 4 * u32::from(logical),
    ));
    let fields = BridgeRouting::GROUP.val(group.into())
        + BridgeRouting::SWIZZLE.val(swizzle.into())
        + BridgeRouting::MAP.val(map.into());
    if register.get() == u32::MAX {
        return None;
    }
    register.modify(fields);
    fields.matches_all(register.get()).then_some(Route {
        group,
        swizzle,
        map,
    })
}

/// The three IOMMU L1 instances of a large Brh IOHC (`IOAGR`, `PCIE0`, `PCIE1`;
/// MSI S4056 V241 `AmdNbioPei` `DAT_75d11540`).
const IOMMU_L1S: [u32; 3] = [iommu::L1_SSP[3], iommu::L1_SSP[0], iommu::L1_SSP[1]];

/// Program a large Brh IOHC's IOMMU L1/L2, dynamic clock gating, and EFR
/// shadow registers (MSI S4056 V241 `AmdNbioPei` `FUN_75cf9e39` +
/// `DAT_75d11500` subtables `75d11914`/`75d11540`/`75d11810`/`75d11740`).
///
/// Assumed policy (matching RS `nbio::rs::iommu_init` and S4056 V241 defaults):
/// dynamic L1/L2 clock gating enabled, x2APIC (`XT`) and Guest APIC (`GA`)
/// interrupt remapping enabled, and SEV-SNP / AVIC / GAM (`GAM = 0`) kept off
/// because fstart does not configure them. Translation stays off until the OS
/// enables it.
pub fn init_iommu(smn: &impl SmnAccess, rb: u8) {
    if rb >= 4 {
        return;
    }
    let stride = u32::from(rb) * 0x10_0000;

    // Subtable 75d11914: IOMMU L2 capability / control defaults.
    smn.reg(SmnReg::<IommuInterrupt::Register>::new(
        0x13f0_007c + stride,
    ))
    .modify(IommuInterrupt::PIN.val(0));
    smn.reg(SmnReg::<IommuMisc::Register>::new(0x13f0_0050 + stride))
        .modify(IommuMisc::HT_ATS_RESERVED::CLEAR);

    // Subtable 75d11540: IOMMU L1 init across IOAGR, PCIE0, PCIE1.
    for &l1 in &IOMMU_L1S {
        let base = l1 + stride;
        smn.reg(SmnReg::<L1Control4::Register>::new(base + 0x00c8))
            .modify(L1Control4::MULTIPLE_ATS::SET + L1Control4::TIMEOUT_EXTEND::SET);
        smn.reg(SmnReg::<L1Misc::Register>::new(base + 0x001c))
            .modify(
                L1Misc::FORCE_INVALID_FILTER::SET
                    + L1Misc::DISABLE_4K_WAIT::SET
                    + L1Misc::ENABLE_NW::CLEAR,
            );
        smn.reg(SmnReg::<L1Feature::Register>::new(base + 0x009c))
            .modify(L1Feature::PMR_LOCK::SET + L1Feature::EXE_LOCK::SET);
        smn.reg(SmnReg::<L1Control2::Register>::new(base + 0x0038))
            .modify(
                L1Control2::RESPONSE_MODE.val(1)
                    + L1Control2::NONCONSUMED_ERROR::SET
                    + L1Control2::CONSUMED_ERROR::SET,
            );
        smn.reg(SmnReg::<L1SdpClkreq::Register>::new(base + 0x00d4))
            .modify(L1SdpClkreq::ALL.val(0x1f));
        smn.reg(SmnReg::<L1CreditMode::Register>::new(base + 0x010c))
            .modify(L1CreditMode::RELOCATE::SET);
    }

    // IOAGR-specific L1 credit allocation while RELOCATE is set.
    let ioagr = iommu::L1_SSP[3] + stride;
    for off in [0x0118u32, 0x0120] {
        smn.reg(SmnReg::<IoagrCredit::Register>::new(ioagr + off))
            .modify(IoagrCredit::VC1.val(3) + IoagrCredit::VC7.val(1));
    }
    smn.reg(SmnReg::<IoagrReadCredit::Register>::new(ioagr + 0x0124))
        .modify(IoagrReadCredit::VC4.val(1));
    smn.reg(SmnReg::<IoagrWriteCredit::Register>::new(ioagr + 0x0128))
        .modify(IoagrWriteCredit::VC4.val(1) + IoagrWriteCredit::VC6.val(1));

    for &l1 in &IOMMU_L1S {
        let base = l1 + stride;
        smn.reg(SmnReg::<L1NonSnp::Register>::new(base + 0x0288))
            .modify(L1NonSnp::DEFAULT_POLICY.val(0x0c) + L1NonSnp::ENABLE::SET);
        smn.reg(SmnReg::<L1CreditMode::Register>::new(base + 0x010c))
            .modify(L1CreditMode::RELOCATE::CLEAR);
        smn.reg(SmnReg::<L1SdpMaxCred::Register>::new(base + 0x4018))
            .modify(L1SdpMaxCred::LIMIT.val(6));
    }

    // Subtable 75d11810: IOMMU L2A/L2B init.
    for addr in [0x13f0_1200u32, 0x1570_00c0] {
        smn.reg(SmnReg::<L2ErrorRule::Register>::new(addr + stride))
            .modify(L2ErrorRule::LOCK::SET);
    }
    for addr in [0x1570_00d0u32, 0x13f0_1250] {
        smn.reg(SmnReg::<L2PageSize::Register>::new(addr + stride))
            .modify(L2PageSize::GUEST.val(0x49) + L2PageSize::HOST.val(0x49));
    }
    smn.reg(SmnReg::<L2Control5::Register>::new(0x13f0_1130 + stride))
        .modify(L2Control5::PARTIAL_GUEST.val(0x49));
    smn.reg(SmnReg::<L2Debug3::Register>::new(0x13f0_111c + stride))
        .modify(L2Debug3::ATS_IW::SET + L2Debug3::MASK_NW::CLEAR + L2Debug3::ATOMIC_FILTER::SET);
    smn.reg(SmnReg::<L2Command::Register>::new(0x13f0_1158 + stride))
        .modify(L2Command::FLUSH_WAIT::SET + L2Command::FLUSH_INVALIDATE::CLEAR);
    for addr in [0x13f0_114cu32, 0x1570_0088] {
        smn.reg(SmnReg::<L2Filter::Register>::new(addr + stride))
            .modify(L2Filter::BYPASS::CLEAR);
    }
    smn.reg(SmnReg::<L2Walker::Register>::new(0x13f0_1150 + stride))
        .modify(
            L2Walker::COHERENT::CLEAR
                + L2Walker::PREFETCH::SET
                + L2Walker::RANGE.val(1)
                + L2Walker::NESTED::SET,
        );
    smn.reg(SmnReg::<IommuEfrShadow1::Register>::new(
        iommu::EFR_SHADOW1.address() + stride,
    ))
    .modify(IommuEfrShadow1::INVALIDATE_ALL::CLEAR);
    for addr in [0x13f0_00e8u32, 0x1570_4398] {
        smn.reg(SmnReg::<L2Credit::Register>::new(addr + stride))
            .modify(L2Credit::ENABLE::SET);
    }
    smn.reg(SmnReg::<L2SdpClkreq::Register>::new(0x13f0_0308 + stride))
        .modify(L2SdpClkreq::ALL.val(0x1f));
    smn.reg(SmnReg::<L2aTimeout::Register>::new(0x1570_0154 + stride))
        .modify(L2aTimeout::LIMIT.val(0x00ff_ffff));

    // Subtable 75d11740: IOMMU L1/L2 dynamic clock gating enabled.
    smn.reg(SmnReg::<L2ClockA::Register>::new(0x1570_00cc + stride))
        .modify(
            L2ClockA::REG_DISABLE::CLEAR
                + L2ClockA::DYNAMIC_DISABLE::CLEAR
                + L2ClockA::CACHE_DISABLE::CLEAR,
        );
    smn.reg(SmnReg::<L2ClockB::Register>::new(0x13f0_1240 + stride))
        .modify(
            L2ClockB::REG_DISABLE::CLEAR
                + L2ClockB::DYNAMIC_DISABLE::CLEAR
                + L2ClockB::MISC_DISABLE::CLEAR
                + L2ClockB::CACHE_DISABLE::CLEAR,
        );
    let l1_clk = L1Clock::DMA::SET
        + L1Clock::CACHE::SET
        + L1Clock::SLAVE::SET
        + L1Clock::PERF::SET
        + L1Clock::MEMORY::SET
        + L1Clock::REG::SET
        + L1Clock::HOSTREQ::SET
        + L1Clock::DMARSP::SET
        + L1Clock::HOSTRSP::SET
        + L1Clock::SION::SET
        + L1Clock::HYSTERESIS.val(0x20)
        + L1Clock::L2::SET;
    for &l1 in &IOMMU_L1S {
        smn.reg(SmnReg::<L1Clock::Register>::new(l1 + 0x00cc + stride))
            .modify(l1_clk);
    }

    // EFR shadow policy: advertise x2APIC (XT) and Guest APIC (GA), keep GAM
    // off (matching RS), and program the L1 0x274 masks.
    smn.reg(iommu::EFR_SHADOW0.offset(stride)).modify(
        iommu::EfrShadow0::XT::SET + iommu::EfrShadow0::GA::SET + iommu::EfrShadow0::GAM::CLEAR,
    );
    smn.reg(iommu::L2A_EFR_SHADOW0.offset(stride))
        .modify(iommu::EfrShadow0::GAM::CLEAR);
    for &l1 in &IOMMU_L1S {
        smn.reg(SmnReg::<L1IntrMask::Register>::new(l1 + 0x0274 + stride))
            .write(L1IntrMask::MASK.val(0x1_ffff));
    }
}

/// Enable a Brh IOMMU PF's MMIO BAR (`D0F2x44/x48`). Returns `Ok(false)` if no
/// IOMMU capability is present (expected on small RBs).
pub fn enable_iommu_bar(bus: u8, base: u32) -> Result<bool, &'static str> {
    enable_iommu_bar_at(0, bus, base)
}

/// Segment-aware [`enable_iommu_bar`].
pub fn enable_iommu_bar_at(segment: u16, bus: u8, base: u32) -> Result<bool, &'static str> {
    use super::iohc::{BarHigh, IommuBar};
    use iommu::{CAPABILITY, cap};
    use tock_registers::LocalRegisterCopy;
    let cfg = EcamDevice::new_address(PciAddress::new(segment, bus, 0, 2));
    let capability = cfg.read32(CAPABILITY + cap::HEADER);
    if iommu::CapHeader::ID.read(capability) != iommu::CAPABILITY_ID {
        return Ok(false);
    }
    if u64::from(base) & (iommu::MMIO_SIZE - 1) != 0 {
        return Err("Brh IOMMU BAR alignment");
    }
    let low = IommuBar::BASE.val(base >> IommuBar::BASE.shift) + IommuBar::ENABLE::SET;
    cfg.try_write32(CAPABILITY + cap::BAR_HIGH, BarHigh::ADDRESS.val(0).value)
        .ok_or("Brh IOMMU BAR high")?;
    cfg.try_write32(CAPABILITY + cap::BAR_LOW, low.value)
        .ok_or("Brh IOMMU BAR low")?;
    let actual =
        LocalRegisterCopy::<u32, IommuBar::Register>::new(cfg.read32(CAPABILITY + cap::BAR_LOW));
    let high =
        LocalRegisterCopy::<u32, BarHigh::Register>::new(cfg.read32(CAPABILITY + cap::BAR_HIGH));
    if (actual.read(IommuBar::BASE) << IommuBar::BASE.shift) != base
        || !actual.is_set(IommuBar::ENABLE)
        || high.read(BarHigh::ADDRESS) != 0
    {
        return Err("Brh IOMMU BAR readback");
    }
    Ok(true)
}

/// Capture an enabled Brh IOMMU's capability and MMIO registers for IVRS,
/// after [`enable_iommu_bar`] and [`init_iommu`] have run.
/// # Safety
/// `base` is an enabled, reserved uncached, routed below-4-GiB IOMMU MMIO window.
pub unsafe fn capture_iommu(bus: u8, base: u32) -> Result<iommu::Iommu, &'static str> {
    // SAFETY: caller's contract.
    unsafe { capture_iommu_at(0, bus, base) }
}

/// Segment-aware [`capture_iommu`].
/// # Safety
/// `base` is an enabled, reserved uncached, routed below-4-GiB IOMMU MMIO window.
pub unsafe fn capture_iommu_at(
    segment: u16,
    bus: u8,
    base: u32,
) -> Result<iommu::Iommu, &'static str> {
    use iommu::{CAPABILITY, cap};
    let cfg = EcamDevice::new_address(PciAddress::new(segment, bus, 0, 2));
    let capability = cfg.read32(CAPABILITY + cap::HEADER);
    // SAFETY: the BAR was enabled and verified at `base` by `enable_iommu_bar`,
    // which is reserved uncached in the identity map.
    unsafe {
        iommu::capture(
            base.into(),
            capability,
            cfg.read32(CAPABILITY + cap::RANGE),
            cfg.read32(CAPABILITY + cap::MISC),
        )
    }
    .ok_or("Brh IOMMU registers")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smn::testing::SmnSpace;
    #[test]
    fn interrupt_layout_uses_the_brh_banks_and_logical_ids() {
        let hw = SmnSpace::default();
        let smn = hw.smn();
        assert!(map_ioapic(&smn, 5, 0xd008_0000, 0xf6, false));
        assert_eq!(hw.get(SmnReg::<()>::new(0x1d51_02f0)), 0xd008_0001);
        assert_eq!(hw.get(SmnReg::<()>::new(0x1d10_1000)), 0xf600_0000);
        assert_eq!(route_interrupt(&smn, 5, 8).unwrap().value(), 0x25);
        assert_eq!(hw.get(SmnReg::<()>::new(0x1d90_0060)), 0x25);
        assert!(route_interrupt(&smn, 5, 9).is_none());
    }

    /// 7.1 and 7.2 of large RB 2 use `N17`/`N18` of its IOAPIC.
    #[test]
    fn nbif_bridges_use_routing_registers_17_and_18() {
        let hw = SmnSpace::default();
        let smn = hw.smn();
        let r = route_interrupt(&smn, 2, nbif_routing(1)).unwrap();
        assert_eq!((r.group, r.swizzle, r.map), (3, 1, 1));
        assert_eq!(hw.get(SmnReg::<()>::new(0x1450_0084)), 0x1_0013);
        let r = route_interrupt(&smn, 2, nbif_routing(2)).unwrap();
        assert_eq!((r.group, r.swizzle, r.map), (4, 1, 2));
        assert_eq!(hw.get(SmnReg::<()>::new(0x1450_0088)), 0x2_0014);
    }

    /// RB 0/3 keep USB and SATA with EPF4 straps; RB 1/2 hide unconnected
    /// USB/SATA; every large RB gets upstream ReqIDs and INTR_LINE_ENABLE.
    #[test]
    fn init_nbif_programs_visibility_upstream_and_interrupts() {
        let hw = SmnSpace::default();
        let smn = hw.smn();
        for rb in 0..4u32 {
            hw.set(SmnReg::<()>::new(0x1013_4800 + (rb << 20)), 0x10ad_1557);
            hw.set(SmnReg::<()>::new(0x1013_5000 + (rb << 20)), 0x1000_0000);
        }
        init_nbif(&smn, 0, 0xe0);
        init_nbif(&smn, 1, 0xa0);
        init_nbif(&smn, 2, 0x00);
        init_nbif(&smn, 3, 0x40);

        // Upstream Requester IDs (Bus:07.1 / Bus:07.2) + port numbers on RB 0/2.
        assert_eq!(hw.get(SmnReg::<()>::new(0x1013_101c)), 0x27e0_0071);
        assert_eq!(hw.get(SmnReg::<()>::new(0x1013_121c)), 0x47e0_0072);
        assert_eq!(hw.get(SmnReg::<()>::new(0x1053_101c)), 0x27e0_0000);
        assert_eq!(hw.get(SmnReg::<()>::new(0x1023_101c)), 0x27a0_0000);
        assert_eq!(hw.get(SmnReg::<()>::new(0x1043_101c)), 0x2740_0000);

        // INTR_LINE_ENABLE includes Dev0 F4 (xHCI) and Dev1 F0/F1 (SATA).
        for rb in 0..4u32 {
            assert_eq!(hw.get(SmnReg::<()>::new(0x1013_a008 + (rb << 20))), 0x0333);
        }

        // USB visible only on RB 0 and RB 3; PSP visible only on RB 1.
        assert_ne!(hw.get(SmnReg::<()>::new(0x1013_4800)) & (1 << 28), 0);
        assert_eq!(hw.get(SmnReg::<()>::new(0x1023_4800)) & (1 << 28), 0);
        assert_eq!(hw.get(SmnReg::<()>::new(0x1033_4800)) & (1 << 28), 0);
        assert_ne!(hw.get(SmnReg::<()>::new(0x1043_4800)) & (1 << 28), 0);
        assert_ne!(hw.get(SmnReg::<()>::new(0x1023_4a00)) & (1 << 28), 0);
        assert_eq!(hw.get(SmnReg::<()>::new(0x1013_4a00)) & (1 << 28), 0);
        assert_eq!(hw.get(SmnReg::<()>::new(0x1013_480c)) & (1 << 30), 1 << 30);
        assert_eq!(hw.get(SmnReg::<()>::new(0x1043_4808)) & (1 << 16), 1 << 16);

        // Unconnected SATA bridge 7.2 hidden on RB 1/2, untouched on RB 0/3.
        assert_eq!(hw.get(SmnReg::<()>::new(0x13b3_8404)), 0);
        assert_eq!(hw.get(SmnReg::<()>::new(0x13c3_8404)), 0x0004_0005);
        assert_eq!(hw.get(SmnReg::<()>::new(0x13d3_8404)), 0x0004_0005);
        assert_eq!(hw.get(SmnReg::<()>::new(0x13e3_8404)), 0);
    }

    #[test]
    fn init_iommu_programs_l1_l2_clock_gating_and_efr_shadow() {
        let hw = SmnSpace::default();
        let smn = hw.smn();
        // Small RB (>= 4) is a no-op.
        init_iommu(&smn, 4);
        assert_eq!(hw.get(SmnReg::<()>::new(0x13f0_1200)), 0);

        init_iommu(&smn, 2);
        let stride = 2 * 0x10_0000;
        // L1s (IOAGR, PCIE0, PCIE1) get L1_CNTRL_4, clock gating, and 0x274.
        for &l1 in &IOMMU_L1S {
            assert_eq!(hw.get(SmnReg::<()>::new(l1 + 0x00c8 + stride)), 0x5);
            assert_eq!(hw.get(SmnReg::<()>::new(l1 + 0x00cc + stride)), 0x8010_7f70);
            assert_eq!(hw.get(SmnReg::<()>::new(l1 + 0x0274 + stride)), 0x0001_ffff);
            // Credit enable bit was cleared after IOAGR credit setup.
            assert_eq!(hw.get(SmnReg::<()>::new(l1 + 0x010c + stride)), 0);
        }
        // L2A/L2B page-size control and EFR shadow XT + GA (GAM cleared).
        assert_eq!(hw.get(SmnReg::<()>::new(0x1570_00d0 + stride)), 0x4949);
        assert_eq!(hw.get(SmnReg::<()>::new(0x13f0_1250 + stride)), 0x4949);
        assert_eq!(hw.get(iommu::EFR_SHADOW0.offset(stride)), 0x0000_0084);
        assert_eq!(hw.get(iommu::L2A_EFR_SHADOW0.offset(stride)), 0);
    }
}
