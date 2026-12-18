// SPDX-License-Identifier: MIT OR Apache-2.0
//! The NBIO IOMMU of every die: its MMIO window and the registers the IVRS
//! describes, after the vendor AMI NbDxe and AmdNbioIOMMUZPDxe (sp4r2 report
//! NBIO_BASE_ZP 3.6 and 3.7). The IOMMU tables of the NBIO early init already
//! set up the L1s and the L2; translation stays off until the OS enables it.
//!
//! The IOMMU is function 2 of device 0 on the die's root bus. Its
//! configuration space is aliased in SMN, with the IOMMU capability at 0x40:
//! NbDxe programs the base at SMN 0x13f00044/48 (D0F2 0x44/0x48),
//! [`IOMMU_BAR`].
//!
//! The NBIO IOMMU (D0F2): MMIO BAR, enable, EFR shadow, L1/L2 addresses and
//! the data IVRS needs (NBIO_SMU §3.7). The L1/L2 init values are in the
//! generated IOMMU tables.
//!
//! D0F2 config registers are reached through their SMN alias at
//! `0x13F0_0000` (+ quadrant), like the AMI root-bridge driver does.
use super::iohc::IOMMU_BAR;
use super::iohc::{BarHigh, IommuBar};
use super::{Nbio, NbioPolicy};
use crate::cpu::Silicon;
use crate::smn::SmnAccess;
use crate::smn::{SmnAddr, SmnReg};
use tock_registers::register_bitfields;
use {
    crate::{df::Die, soc::Soc},
    fstart_core::mmio::MmioReadOnly,
    fstart_log::Hex,
    fstart_pci::{ConfigRegionAccess, ConfigRegister, PciAddress},
    tock_registers::{
        LocalRegisterCopy,
        interfaces::{ReadWriteable, Readable, Writeable},
        register_structs,
    },
};

/// Offset of the IOMMU capability in D0F2's configuration space.
pub const CAPABILITY: u16 = 0x40;
pub const CAPABILITY_ID: u32 = 0x0f;

register_bitfields![u32,
    pub CapHeader [ID OFFSET(0) NUMBITS(8) []],
    /// The writable EFR shadow, D0F2x80 (`0x13f0_0080`, 32-bit) and its L2A
    /// copy (`0x1570_4330`, 32-bit; INF names).
    pub EfrShadow0 [
        XT OFFSET(2) NUMBITS(1) [],
        /// Milan SNP-style bits 4, 5 (cleared by PCD 0x1C2).
        SNP_LO OFFSET(4) NUMBITS(2) [],
        GA OFFSET(7) NUMBITS(1) [],
        /// RS's AVIC capability bits.
        SNP_AVIC OFFSET(18) NUMBITS(3) [],
        GAM OFFSET(21) NUMBITS(3) []
    ],
    /// D0F2x84 (`0x13f0_0084`, 32-bit) and its L2A copy (`0x1570_4334`, 32-bit).
    pub EfrShadow1 [
        INVALIDATE_ALL OFFSET(19) NUMBITS(1) [],
        BIT21 OFFSET(21) NUMBITS(1) [],
        BIT22 OFFSET(22) NUMBITS(1) [],
        /// Bit 31 (RS `SNP`).
        SNP OFFSET(31) NUMBITS(1) []
    ],
    /// L2 `IOMMU_INTERRUPT` (`0x13F0007C`, 32-bit).
    pub Interrupt [
        PIN OFFSET(0) NUMBITS(3) []
    ],
    /// D0F2x50 IOMMU misc (`0x13F00050`, 32-bit).
    pub IommuMisc [
        HT_ATS_RESERVED OFFSET(22) NUMBITS(1) []
    ],
    /// L1 control 4 (`+0xC8`, 32-bit).
    pub L1Control4 [
        MULTIPLE_ATS OFFSET(0) NUMBITS(1) [],
        TIMEOUT_EXTEND OFFSET(2) NUMBITS(1) []
    ],
    /// L1 misc (`+0x1C`, 32-bit).
    pub L1Misc [
        FORCE_INVALID_FILTER OFFSET(6) NUMBITS(1) [],
        DISABLE_4K_WAIT OFFSET(12) NUMBITS(1) [],
        ENABLE_NW OFFSET(17) NUMBITS(1) []
    ],
    /// L1 feature control (`+0x9C`, 32-bit).
    pub L1Feature [
        PMR_LOCK OFFSET(1) NUMBITS(1) [],
        EXE_LOCK OFFSET(2) NUMBITS(1) []
    ],
    /// L1 control 2 (`+0x38`, 32-bit).
    pub L1Control2 [
        RESPONSE_MODE OFFSET(24) NUMBITS(3) [],
        NONCONSUMED_ERROR OFFSET(27) NUMBITS(1) [],
        CONSUMED_ERROR OFFSET(28) NUMBITS(1) []
    ],
    /// L1 wake / SDP clock request (`+0xD4`, 32-bit).
    pub L1SdpClkreq [
        /// Wake/DMA request bit 0 (RS `L1Wake`).
        DMA OFFSET(0) NUMBITS(1) [],
        /// All five SDP clock-request enable bits (Brh).
        ALL OFFSET(0) NUMBITS(5) []
    ],
    /// L1 clock control (`+0xCC`, 32-bit).
    pub L1Clock [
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
    /// L1 interrupt mask (`+0x274`, 32-bit).
    pub L1IntrMask [
        MASK OFFSET(0) NUMBITS(17) []
    ],
    /// IOAGR L1 XT support (`0x153000DC`, 32-bit).
    pub L1Support [
        XT OFFSET(5) NUMBITS(1) []
    ],
    /// IOAGR credit mode / L1 relocation mode (`+0x10C`, 32-bit).
    pub CreditMode [
        RELOCATE OFFSET(31) NUMBITS(1) []
    ],
    /// IOAGR VC1/VC7 credits (`0x15300118`, `0x15300120`, 32-bit).
    pub IoagrCredit [
        VC1 OFFSET(8) NUMBITS(8) [],
        VC7 OFFSET(24) NUMBITS(8) []
    ],
    /// IOAGR read credits (`0x15300124`, 32-bit).
    pub ReadCredit [
        VC4 OFFSET(16) NUMBITS(4) []
    ],
    /// IOAGR write credits (`0x15300128`, 32-bit).
    pub WriteCredit [
        VC4 OFFSET(16) NUMBITS(4) [],
        VC6 OFFSET(24) NUMBITS(4) []
    ],
    /// L1 non-SNP default policy (`+0x288`, 32-bit).
    pub L1NonSnp [
        DEFAULT_POLICY OFFSET(0) NUMBITS(9) [],
        ENABLE OFFSET(30) NUMBITS(1) []
    ],
    /// L1 SDP max credit (`+0x4018`, 32-bit).
    pub L1SdpMaxCred [
        LIMIT OFFSET(5) NUMBITS(3) []
    ],
    /// L2 error rule lock (`0x13F01200`, `0x157000C0`, 32-bit).
    pub ErrorRule [
        LOCK OFFSET(0) NUMBITS(1) []
    ],
    /// Supported page sizes (`0x157000D0`, `0x13F01250`, 32-bit).
    pub PageSize [
        GUEST OFFSET(0) NUMBITS(7) [],
        HOST OFFSET(8) NUMBITS(7) []
    ],
    /// L2 control 5 (`0x13F01130`, 32-bit).
    pub Control5 [
        PARTIAL_GUEST OFFSET(12) NUMBITS(7) []
    ],
    /// L2 misc (`0x13F0111C`, 32-bit).
    pub L2Misc [
        ATS_IW OFFSET(0) NUMBITS(1) [],
        MASK_NW OFFSET(1) NUMBITS(1) [],
        ATOMIC_FILTER OFFSET(2) NUMBITS(1) []
    ],
    /// L2 command control (`0x13F01158`, 32-bit).
    pub Command [
        FLUSH_WAIT OFFSET(1) NUMBITS(1) [],
        FLUSH_INVALIDATE OFFSET(2) NUMBITS(1) []
    ],
    /// L2 filter control (`0x13F0114C`, `0x15700088`, 32-bit).
    pub Filter [
        BYPASS OFFSET(0) NUMBITS(1) []
    ],
    /// L2 table walker control (`0x13F01150`, 32-bit).
    pub Walker [
        COHERENT OFFSET(6) NUMBITS(1) [],
        PREFETCH OFFSET(8) NUMBITS(1) [],
        RANGE OFFSET(12) NUMBITS(3) [],
        NESTED OFFSET(25) NUMBITS(1) []
    ],
    /// L2A clock control (`0x157000CC`, 32-bit).
    pub ClockA [
        REG_DISABLE OFFSET(0) NUMBITS(1) [],
        DYNAMIC_DISABLE OFFSET(1) NUMBITS(1) [],
        CACHE_DISABLE OFFSET(2) NUMBITS(1) []
    ],
    /// L2B clock control (`0x13F01240`, 32-bit).
    pub ClockB [
        REG_DISABLE OFFSET(0) NUMBITS(1) [],
        DYNAMIC_DISABLE OFFSET(1) NUMBITS(1) [],
        MISC_DISABLE OFFSET(2) NUMBITS(1) [],
        CACHE_DISABLE OFFSET(3) NUMBITS(1) []
    ],
    /// L2 credit control (`0x13F000E8`, `0x15704398`, 32-bit).
    pub L2Credit [
        ENABLE OFFSET(2) NUMBITS(1) []
    ],
    /// L2 SDP clock-request control (`0x13F00308`, 32-bit).
    pub L2SdpClkreq [
        ALL OFFSET(0) NUMBITS(5) []
    ],
    /// L2A timeout (`0x15700154`, 32-bit).
    pub L2aTimeout [
        LIMIT OFFSET(0) NUMBITS(28) []
    ]
];
/// The IOMMU's PCI config space (D0F2) in SMN.
const L2_CONFIG: u32 = 0x13f0_0000;
/// Writable EFR shadow low dword (D0F2x80, `0x13f0_0080`, 32-bit).
pub const EFR_SHADOW0: SmnReg<EfrShadow0::Register> = SmnReg::new(L2_CONFIG + 0x80);
/// Writable EFR shadow high dword (D0F2x84, `0x13f0_0084`, 32-bit).
pub const EFR_SHADOW1: SmnReg<EfrShadow1::Register> = SmnReg::new(L2_CONFIG + 0x84);
/// L2A copy of EFR shadow low dword (`0x1570_4330`, 32-bit).
pub const L2A_EFR_SHADOW0: SmnReg<EfrShadow0::Register> = SmnReg::new(0x1570_4330);
/// L2A copy of EFR shadow high dword (`0x1570_4334`, 32-bit).
pub const L2A_EFR_SHADOW1: SmnReg<EfrShadow1::Register> = SmnReg::new(0x1570_4334);
pub const L2_CP_CONTROL_1: SmnReg = SmnReg::new(0x13f0_115c);
/// The L2's copy of IOHC SB_LOCATION.
pub const L2_SB_LOCATION: SmnReg = SmnReg::new(0x13f0_112c);
/// The L1 instances: PCIE0, PCIE1, NBIF, IOAGR on SSP/GN; four on ZP.
pub const L1_SSP: [SmnAddr; 4] = [0x1470_0000, 0x14b0_0000, 0x14f0_0000, 0x1530_0000];
pub const L1_ZP: [SmnAddr; 4] = [0x1470_0000, 0x1480_0000, 0x1490_0000, 0x14a0_0000];
/// The IOMMU L1s of an RS/Brh IO die: PCIE0, PCIE1 and IOAGR.
pub(super) const IOMMU_L1: [SmnAddr; 3] = [0x1470_0000, 0x14b0_0000, 0x1530_0000];
/// L2 `IOMMU_INTERRUPT` (`0x13f0_007c`, 32-bit).
pub(super) const L2_INTERRUPT: SmnReg<Interrupt::Register> = SmnReg::new(0x13f0_007c);
/// D0F2x50 IOMMU misc (`0x13f0_0050`, 32-bit).
pub(super) const L2_MISC: SmnReg<IommuMisc::Register> = SmnReg::new(0x13f0_0050);
/// L2 misc control (`0x13f0_111c`, 32-bit).
pub(super) const L2_MISC_CONTROL: SmnReg<L2Misc::Register> = SmnReg::new(0x13f0_111c);
/// L2 control 5 (`0x13f0_1130`, 32-bit).
pub(super) const L2_PARTIAL: SmnReg<Control5::Register> = SmnReg::new(0x13f0_1130);
/// L2B filter control (`0x13f0_114c`, 32-bit).
pub(super) const L2_FILTER: SmnReg<Filter::Register> = SmnReg::new(0x13f0_114c);
/// L2 table walker control (`0x13f0_1150`, 32-bit).
pub(super) const L2_WALKER: SmnReg<Walker::Register> = SmnReg::new(0x13f0_1150);
/// L2 command control (`0x13f0_1158`, 32-bit).
pub(super) const L2_COMMAND: SmnReg<Command::Register> = SmnReg::new(0x13f0_1158);
/// L2B error rule lock (`0x13f0_1200`, 32-bit).
pub(super) const L2_ERROR_RULE: SmnReg<ErrorRule::Register> = SmnReg::new(0x13f0_1200);
/// L2B clock control (`0x13f0_1240`, 32-bit).
pub(super) const L2_CLOCK: SmnReg<ClockB::Register> = SmnReg::new(0x13f0_1240);
/// L2B supported page sizes (`0x13f0_1250`, 32-bit).
pub(super) const L2_PAGE_SIZE: SmnReg<PageSize::Register> = SmnReg::new(0x13f0_1250);
/// L2A filter control (`0x1570_0088`, 32-bit).
pub(super) const L2A_FILTER: SmnReg<Filter::Register> = SmnReg::new(0x1570_0088);
/// L2A error rule lock (`0x1570_00c0`, 32-bit).
pub(super) const L2A_ERROR_RULE: SmnReg<ErrorRule::Register> = SmnReg::new(0x1570_00c0);
/// L2A clock control (`0x1570_00cc`, 32-bit).
pub(super) const L2A_CLOCK: SmnReg<ClockA::Register> = SmnReg::new(0x1570_00cc);
/// L2A supported page sizes (`0x1570_00d0`, 32-bit).
pub(super) const L2A_PAGE_SIZE: SmnReg<PageSize::Register> = SmnReg::new(0x1570_00d0);
/// L2B credit control (`0x13f0_00e8`, 32-bit).
pub(super) const L2_CREDIT: SmnReg<L2Credit::Register> = SmnReg::new(0x13f0_00e8);
/// L2A credit control (`0x1570_4398`, 32-bit).
pub(super) const L2A_CREDIT: SmnReg<L2Credit::Register> = SmnReg::new(0x1570_4398);
/// L2 SDP clock-request control (`0x13f0_0308`, 32-bit).
pub(super) const L2_SDP_CLKREQ: SmnReg<L2SdpClkreq::Register> = SmnReg::new(0x13f0_0308);
/// L2A timeout (`0x1570_0154`, 32-bit).
pub(super) const L2A_TIMEOUT: SmnReg<L2aTimeout::Register> = SmnReg::new(0x1570_0154);
/// IOAGR L1 XT support (`0x1530_00dc`, 32-bit).
pub(super) const IOAGR_SUPPORT: SmnReg<L1Support::Register> = SmnReg::new(0x1530_00dc);
/// IOAGR credit mode (`0x1530_010c`, 32-bit).
pub(super) const IOAGR_CREDIT_MODE: SmnReg<CreditMode::Register> = SmnReg::new(0x1530_010c);
/// IOAGR VC1/VC7 credit registers (`0x1530_0118`, `0x1530_0120`, 32-bit).
pub(super) const IOAGR_CREDITS: [SmnReg<IoagrCredit::Register>; 2] =
    [SmnReg::new(0x1530_0118), SmnReg::new(0x1530_0120)];
/// IOAGR read credits (`0x1530_0124`, 32-bit).
pub(super) const IOAGR_READ_CREDIT: SmnReg<ReadCredit::Register> = SmnReg::new(0x1530_0124);
/// IOAGR write credits (`0x1530_0128`, 32-bit).
pub(super) const IOAGR_WRITE_CREDIT: SmnReg<WriteCredit::Register> = SmnReg::new(0x1530_0128);
/// An L1's copy of IOHC SB_LOCATION (the IOAGR's on SSP/GN, the second
/// L1's on RV).
pub const fn l1_sb_location(l1: SmnAddr) -> SmnReg {
    SmnReg::new(l1 + 0x24)
}
/// The IOMMU MMIO window, 512 KiB aligned.
pub const MMIO_SIZE: u64 = 512 << 10;
/// The registers of the IOMMU capability, by their offset from
/// [`CAPABILITY`] in D0F2's configuration space and in its SMN copy:
/// the header, the MMIO BAR (low and high dwords,
/// [`super::iohc::IommuBar`] and [`super::iohc::BarHigh`]), the range and
/// miscellaneous information 0, each 32-bit.
pub mod cap {
    pub const HEADER: u16 = 0x00;
    pub const BAR_LOW: u16 = 0x04;
    pub const BAR_HIGH: u16 = 0x08;
    pub const RANGE: u16 = 0x0c;
    pub const MISC: u16 = 0x10;
}
pub const CAP_HEADER: SmnReg<CapHeader::Register> =
    SmnReg::new(L2_CONFIG + (CAPABILITY + cap::HEADER) as u32);
const _: () = assert!(IOMMU_BAR.low.address() == CAP_HEADER.address() + cap::BAR_LOW as u32);
pub const RANGE: SmnReg = SmnReg::new(CAP_HEADER.address() + cap::RANGE as u32);
pub const MISC: SmnReg = SmnReg::new(CAP_HEADER.address() + cap::MISC as u32);

register_structs! {
    Mmio {
        (0x0000 => _reserved0),
        (0x0018 => control: MmioReadOnly<u64>),
        (0x0020 => _reserved1),
        (0x0030 => efr: MmioReadOnly<u64>),
        (0x0038 => _reserved2),
        (0x01a0 => efr2: MmioReadOnly<u64>),
        (0x01a8 => _reserved3),
        (0x4000 => counter_config: MmioReadOnly<u64>),
        (0x4008 => @END),
    }
}

/// Map the 512 KiB of IOMMU registers of `die` at `base` (512 KiB aligned,
/// outside the PCI windows so nothing moves it) and return it, `None`
/// without an IOMMU.
pub fn init_bar<S: Soc, P: ConfigRegionAccess + Copy>(die: &Die<S, P>, base: u32) -> Option<u32> {
    let smn = die.smn();
    if smn.reg(CAP_HEADER).read(CapHeader::ID) != CAPABILITY_ID {
        fstart_log::error!("IOMMU {}: no IOMMU capability", die.index());
        return None;
    }
    IOMMU_BAR.map(&smn, base);
    fstart_log::info!("IOMMU {}: MMIO at {}", die.index(), Hex(base.into()));
    Some(base)
}

/// What the IVRS describes of an IOMMU: the capability header, range and
/// miscellaneous information 0 registers and MMIO 0x18 (control), 0x30
/// (EFR), 0x1a0 (EFR2) and 0x4000 (counter configuration).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Iommu {
    pub base: u64,
    pub capability: u32,
    pub range: u32,
    pub misc: u32,
    pub control: u64,
    pub efr: u64,
    pub efr2: u64,
    pub counter_config: u64,
}

/// The IOMMU of `die` as [`init_bar`] mapped it, `None` if it isn't mapped
/// or its MMIO doesn't decode.
///
/// # Safety
/// The IOMMU MMIO is identity mapped and uncached.
pub unsafe fn read<S: Soc, P: ConfigRegionAccess + Copy>(die: &Die<S, P>) -> Option<Iommu> {
    let smn = die.smn();
    let base = IOMMU_BAR.base(&smn)?;
    let capability = smn.reg(CAP_HEADER).get();
    let range = smn.reg(RANGE).get();
    let misc = smn.reg(MISC).get();
    // SAFETY: the enabled IOMMU register window, per the caller.
    let Some(iommu) = (unsafe { capture(base, capability, range, misc) }) else {
        fstart_log::error!("IOMMU {}: MMIO doesn't decode", die.index());
        return None;
    };
    fstart_log::debug!(
        "IOMMU {}: capability {} EFR {}",
        die.index(),
        Hex(iommu.capability.into()),
        Hex(iommu.efr)
    );
    Some(iommu)
}

/// AMD IOMMU capability in PCI configuration space, not the SMN alias.
pub(super) struct Capability<'a, P> {
    pub address: PciAddress,
    header: ConfigRegister<&'a P, CapHeader::Register>,
    low: ConfigRegister<&'a P, IommuBar::Register>,
    high: ConfigRegister<&'a P, BarHigh::Register>,
    range: ConfigRegister<&'a P>,
    misc: ConfigRegister<&'a P>,
}

impl<'a, P: ConfigRegionAccess> Capability<'a, P> {
    /// Bind D0F2's IOMMU capability at [`CAPABILITY`] on `segment:bus`.
    ///
    /// # Safety
    /// The caller owns D0F2's IOMMU capability registers on `segment:bus`
    /// while this handle is used.
    pub(super) const unsafe fn new(pci: &'a P, segment: u16, bus: u8) -> Self {
        let address = fstart_pci::address(segment, bus, 0x02);
        let offset = CAPABILITY;
        // SAFETY: these five aligned dwords belong to D0F2's IOMMU capability.
        unsafe {
            Self {
                address,
                header: ConfigRegister::new(pci, address, offset + cap::HEADER),
                low: ConfigRegister::new(pci, address, offset + cap::BAR_LOW),
                high: ConfigRegister::new(pci, address, offset + cap::BAR_HIGH),
                range: ConfigRegister::new(pci, address, offset + cap::RANGE),
                misc: ConfigRegister::new(pci, address, offset + cap::MISC),
            }
        }
    }

    pub(super) fn is_present(&self) -> bool {
        self.header.read(CapHeader::ID) == CAPABILITY_ID
    }

    /// Decoded 64-bit MMIO base when enabled and nonzero; reads `BAR_HIGH`
    /// only when `BAR_LOW` has [`IommuBar::ENABLE`] set.
    pub(super) fn bar(&self) -> Option<u64> {
        decode_bar(self.low.get(), || self.high.get())
    }

    /// Phoenix and Brh write the address and enable bit together.
    pub(super) fn map_below_4g(&self, base: u32) {
        debug_assert_eq!(u64::from(base) & (MMIO_SIZE - 1), 0);
        self.high.set(0);
        self.low
            .write(IommuBar::BASE.val(base >> IommuBar::BASE.shift) + IommuBar::ENABLE::SET);
    }

    /// Map the 512 KiB MMIO window below 4 GiB with two low writes (RS):
    /// zero high, write base, then write base + enable.
    pub(super) fn map_below_4g_two_step(&self, base: u32) {
        debug_assert_eq!(u64::from(base) & (MMIO_SIZE - 1), 0);
        let address = IommuBar::BASE.val(base >> IommuBar::BASE.shift);
        self.high.set(0);
        self.low.write(address);
        self.low.write(address + IommuBar::ENABLE::SET);
    }

    /// Capture the capability registers and MMIO at `base` for IVRS.
    ///
    /// # Safety
    /// `base` is the IOMMU's enabled register window, identity mapped and
    /// uncached.
    pub(super) unsafe fn capture_at(&self, base: u64) -> Option<Iommu> {
        // SAFETY: caller's contract.
        unsafe { capture(base, self.header.get(), self.range.get(), self.misc.get()) }
    }
}

/// Decode the 64-bit IOMMU MMIO base from the capability's BAR low and high
/// dwords (`D0F2x44/48`), returning `None` when disabled or zero.
///
/// Bits 31:19 of `low` (512 KiB aligned) combine with bits 15:0 of `high`
/// (`BarHigh::ADDRESS`, 48-bit physical address). Bit 0 of `low` is the
/// IOMMU BAR enable bit, not a PCI I/O BAR indicator.
fn decode_bar(low: u32, high: impl FnOnce() -> u32) -> Option<u64> {
    let low = LocalRegisterCopy::<u32, IommuBar::Register>::new(low);
    if !low.is_set(IommuBar::ENABLE) {
        return None;
    }
    let high = LocalRegisterCopy::<u32, BarHigh::Register>::new(high());
    let base = u64::from(high.read(BarHigh::ADDRESS)) << 32
        | u64::from(low.read(IommuBar::BASE)) << IommuBar::BASE.shift;
    (base != 0).then_some(base)
}

/// The IOMMU on `bus:00.2` from its PCI capability registers, `None` if the
/// capability is absent, its BAR isn't enabled, or its MMIO doesn't decode.
///
/// # Safety
/// The IOMMU MMIO is identity mapped and uncached.
pub unsafe fn read_pci<P: ConfigRegionAccess>(pci: &P, segment: u16, bus: u8) -> Option<Iommu> {
    // SAFETY: D0F2's IOMMU capability registers; BSP only.
    let cap = unsafe { Capability::new(pci, segment, bus) };
    let capability = cap.header.get();
    if CapHeader::ID.read(capability) != CAPABILITY_ID {
        return None;
    }
    let base = cap.bar()?;
    let range = cap.range.get();
    let misc = cap.misc.get();
    // SAFETY: the enabled IOMMU register window, per the caller.
    let Some(iommu) = (unsafe { capture(base, capability, range, misc) }) else {
        fstart_log::error!("IOMMU bus {}: MMIO at {} doesn't decode", bus, Hex(base));
        return None;
    };
    fstart_log::debug!(
        "IOMMU bus {}: capability {} EFR {}",
        bus,
        Hex(iommu.capability.into()),
        Hex(iommu.efr)
    );
    Some(iommu)
}

/// L1 offset whose bit 4 Milan's SNP policy clears (unnamed).
const L1_0DC: SmnAddr = 0xdc;

impl<P: ConfigRegionAccess + Clone> Nbio<P> {
    /// Capture IVRS registers on SP3. Read the placed base through the SMN
    /// alias, the capability via PCI, and MMIO in low/high dword pairs.
    ///
    /// # Safety
    /// The NBIO's IOMMU window is enabled, identity mapped and uncached.
    pub unsafe fn capture_iommu(&self) -> Option<Iommu> {
        let base = self.iommu_bar()?;
        // SAFETY: the NBIO owns this root bus during table construction.
        let cap = unsafe { Capability::new(&self.pci, self.smn.segment(), self.bus()) };
        let capability = cap.header.get();
        if CapHeader::ID.read(capability) != CAPABILITY_ID {
            return None;
        }
        let read_mmio = |offset: usize| {
            let p = (base + offset as u64) as usize as *const u32;
            // SAFETY: caller's contract.
            unsafe {
                u64::from(fstart_core::mmio::read32(p))
                    | u64::from(fstart_core::mmio::read32(p.add(1))) << 32
            }
        };
        let iommu = Iommu {
            base,
            capability,
            range: cap.range.get(),
            misc: cap.misc.get(),
            control: read_mmio(core::mem::offset_of!(Mmio, control)),
            efr: read_mmio(core::mem::offset_of!(Mmio, efr)),
            efr2: read_mmio(core::mem::offset_of!(Mmio, efr2)),
            counter_config: read_mmio(core::mem::offset_of!(Mmio, counter_config)),
        };
        (iommu.efr != u64::MAX).then_some(iommu)
    }

    /// The L1 instances of this NBIO.
    pub fn iommu_l1s(&self) -> [SmnAddr; 4] {
        let l1 = match self.generation {
            Silicon::Zp => L1_ZP,
            Silicon::Ssp | Silicon::Gn => L1_SSP,
        };
        l1.map(|a| self.at(a))
    }

    /// Place the IOMMU MMIO (512 KiB, 512 KiB aligned, below 4 GiB on Milan's
    /// AGESA path) without enabling it (`gn.iommu_bar`, AMI PciRootBridge).
    pub fn set_iommu_bar(&self, base: u64) {
        debug_assert_eq!(base % MMIO_SIZE, 0);
        self.reg(IOMMU_BAR.high)
            .write(BarHigh::ADDRESS.val((base >> 32) as u32));
        self.reg(IOMMU_BAR.low)
            .write(IommuBar::BASE.val((base >> 19) as u32 & 0x1fff));
    }

    /// The IOMMU MMIO base, if placed.
    pub fn iommu_bar(&self) -> Option<u64> {
        let lo = self.read32(self.at(IOMMU_BAR.low.address()))? & 0xfff8_0000;
        let hi = self.read32(self.at(IOMMU_BAR.high.address()))? as u64;
        let base = hi << 32 | lo as u64;
        (base != 0).then_some(base)
    }

    /// Enable the IOMMU when its BAR is placed (IOMMU DXE: cap+4 |= 1,
    /// S3-saved by AGESA). Returns whether it was enabled.
    pub fn iommu_enable(&self) -> bool {
        if self.iommu_bar().is_none() {
            return false;
        }
        self.reg(IOMMU_BAR.low).modify(IommuBar::ENABLE::SET);
        true
    }

    /// The IOMMU-PEI direct steps after the IOMMU table: EFR shadow XT/GA
    /// (Rome PCD 0xE, Milan PCD 0x2C), Milan's SNP/GAM bits, CP control and
    /// per-NBIO enable (NBIO_SMU §3.7, `gn.iommu_snp_bits`,
    /// `gn.iommu_enable_pcds`).
    pub fn iommu_post_table(&self, policy: &NbioPolicy) {
        let shadow0 = self.reg(EFR_SHADOW0);
        if self.generation != Silicon::Zp && policy.iommu_xt_ga(self.generation) {
            shadow0.modify(EfrShadow0::XT::SET + EfrShadow0::GA::SET);
        }
        if self.generation != Silicon::Gn {
            return;
        }
        let m = &policy.milan;
        let l2a0 = self.reg(L2A_EFR_SHADOW0);
        let shadow1 = self.reg(EFR_SHADOW1);
        if m.iommu_snp_clear {
            let clear = EfrShadow0::SNP_LO::CLEAR + EfrShadow0::GAM::CLEAR;
            shadow0.modify(clear);
            l2a0.modify(clear);
            self.iommu_l1s()
                .iter()
                .for_each(|&l1| self.modify32(l1 + L1_0DC, 1 << 4, 0));
            shadow1.modify(EfrShadow1::BIT21::CLEAR + EfrShadow1::BIT22::CLEAR);
            self.reg(L2A_EFR_SHADOW1).modify(EfrShadow1::BIT21::CLEAR);
        } else {
            shadow1.modify(EfrShadow1::SNP::CLEAR);
            shadow0.modify(EfrShadow0::GAM.val(m.iommu_gam as u32));
            l2a0.modify(EfrShadow0::GAM.val(m.iommu_gam as u32));
        }
        if m.iommu_cp_control1_bit2 {
            self.modify32(self.at(L2_CP_CONTROL_1.address()), 0, 1 << 2);
        }
        let per_nbio = m
            .iommu_per_nbio
            .get(self.socket as usize)
            .and_then(|s| s.get(self.index as usize))
            .copied()
            .unwrap_or(true);
        if !per_nbio {
            self.disable_iommu();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::dies::Pci;

    #[test]
    fn maps_each_die_with_an_iommu_in_its_pool() {
        let pci = Pci::new(&[0, 0x40], |_| [0; 6]);
        let dies = pci.dies();
        pci.set_smn(0, CAP_HEADER, 0x1964_000f);
        pci.set_smn(0, IOMMU_BAR.high, 0xdead);
        assert_eq!(init_bar(&dies[0], 0xfe60_0000), Some(0xfe60_0000));
        assert_eq!(pci.smn(0, IOMMU_BAR.low), 0xfe60_0001);
        assert_eq!(pci.smn(0, IOMMU_BAR.high), 0);
        // No IOMMU capability: left alone.
        assert_eq!(init_bar(&dies[1], 0xc000_0000), None);
        assert_eq!(pci.smn(1, IOMMU_BAR.low), 0);
        assert_eq!(unsafe { read(&dies[1]) }, None);
    }

    #[test]
    fn decodes_iommu_bar_fields() {
        assert_eq!(decode_bar(0xfd30_0000, || unreachable!()), None);
        assert_eq!(decode_bar(0x0007_ffff, || 0xffff_0000), None);
        assert_eq!(decode_bar(0xfd30_0001, || 0), Some(0xfd30_0000));
        assert_eq!(
            decode_bar(0xfd37_ffff, || 0xdead_0012),
            Some(0x0012_fd30_0000)
        );
    }
}

#[cfg(test)]
mod nbio_tests {
    use super::*;
    use crate::nbio::nbio_tests::nbio;

    #[test]
    fn bar_and_enable() {
        let (m, n) = nbio(Silicon::Ssp, 3, 0x60);
        assert!(!n.iommu_enable());
        n.set_iommu_bar(0xB008_0000);
        assert!(n.iommu_enable());
        assert_eq!(m.0.borrow().smn[&(0x60, 0x1420_0044)], 0xB008_0001);
        assert_eq!(n.iommu_bar(), Some(0xB008_0000));
    }

    #[test]
    fn efr_shadow_defaults() {
        let (m, r) = nbio(Silicon::Ssp, 0, 0);
        r.iommu_post_table(&NbioPolicy::default());
        assert!(
            !m.0.borrow().smn.contains_key(&(0, EFR_SHADOW0.address())),
            "Rome: off"
        );

        let (m, g) = nbio(Silicon::Gn, 0, 0);
        m.0.borrow_mut()
            .smn
            .insert((0, EFR_SHADOW1.address()), 0x8000_0000);
        g.iommu_post_table(&NbioPolicy::default());
        let s = m.0.borrow();
        assert_eq!(s.smn[&(0, EFR_SHADOW0.address())], 0x84);
        assert_eq!(s.smn[&(0, EFR_SHADOW1.address())], 0);
    }
}

/// The IOMMU whose registers are at `base`, with its capability header,
/// range and misc registers as its configuration space has them; `None`
/// if its MMIO doesn't decode.
///
/// # Safety
/// `base` is the IOMMU's enabled register window, identity mapped and
/// uncached.
pub unsafe fn capture(base: u64, capability: u32, range: u32, misc: u32) -> Option<Iommu> {
    // SAFETY: the caller's contract.
    let mmio = unsafe { &*(base as usize as *const Mmio) };
    let iommu = Iommu {
        base,
        capability,
        range,
        misc,
        control: mmio.control.get(),
        efr: mmio.efr.get(),
        efr2: mmio.efr2.get(),
        counter_config: mmio.counter_config.get(),
    };
    (iommu.efr != u64::MAX).then_some(iommu)
}
