// SPDX-License-Identifier: MIT OR Apache-2.0
//! The NBIO IOMMU of every die: its MMIO window and the registers the IVRS
//! describes, after the vendor AMI NbDxe and AmdNbioIOMMUZPDxe (sp4r2 report
//! NBIO_BASE_ZP 3.6 and 3.7). The IOMMU tables of the NBIO early init already
//! set up the L1s and the L2; translation stays off until the OS enables it.
//!
//! The IOMMU is function 2 of device 0 on the die's root bus. Its
//! configuration space is aliased in SMN, with the IOMMU capability at 0x40:
//! NbDxe programs the base at SMN 0x13f00044/48 (D0F2 0x44/0x48),
//! [`Capability`].
//!
//! The NBIO IOMMU (D0F2): MMIO BAR, enable, EFR shadow, L1/L2 addresses and
//! the data IVRS needs (NBIO_SMU §3.7). The L1/L2 init values are in the
//! generated IOMMU tables.
//!
//! D0F2 config registers are reached through their SMN alias at
//! `0x13F0_0000` (+ quadrant), like the AMI root-bridge driver does.
use super::iohc::BarHigh;
use super::{Nbio, NbioPolicy};
use crate::cpu::Silicon;
use crate::smn::SmnAccess;
use crate::smn::{SmnAddr, SmnReg};
use crate::window::{At, ConfigWindow, SmnWindow, Window};
use core::num::NonZeroU64;
use tock_registers::{fields::FieldValue, register_bitfields};
use {
    crate::{df::Die, soc::Soc},
    fstart_core::mmio::{BarReg, MmioWindow},
    fstart_log::Hex,
    fstart_pci::ConfigRegionAccess,
    tock_registers::interfaces::{ReadWriteable, Readable, Writeable},
};

/// Offset of the IOMMU capability in D0F2's configuration space.
pub const CAPABILITY: u16 = 0x40;
const CAPABILITY_ID: u32 = 0x0f;

register_bitfields![u32,
    /// The capability header (D0F2x40, 32-bit).
    pub CapHeader [ID OFFSET(0) NUMBITS(8) []],
    /// The capability's base address low (D0F2x44, 32-bit); the base is
    /// 512 KiB aligned.
    pub IommuBar [
        ENABLE OFFSET(0) NUMBITS(1) [],
        BASE OFFSET(19) NUMBITS(13) []
    ],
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
/// D0F2x50 IOMMU misc (`0x13f0_0050`, 32-bit): the capability's
/// miscellaneous information 0 in D0F2's SMN alias.
pub(super) const L2_MISC: SmnReg<IommuMisc::Register> = SmnReg::new(L2_CONFIG + MISC.offset);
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
const _: () = assert!(MMIO_SIZE == 1 << IommuBar::BASE.shift);

/// An address the BAR can decode the MMIO window at: not zero, where a BAR
/// decodes no window, 512 KiB aligned and within the 48 bits the BAR holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Base(NonZeroU64);

impl Base {
    /// `base` if the BAR can decode the window there.
    pub const fn new(base: u64) -> Option<Self> {
        match NonZeroU64::new(base) {
            Some(nonzero) if base.is_multiple_of(MMIO_SIZE) && base >> 48 == 0 => {
                Some(Self(nonzero))
            }
            _ => None,
        }
    }

    pub const fn get(self) -> u64 {
        self.0.get()
    }

    /// The base in the BAR's low dword.
    fn low(self) -> FieldValue<u32, IommuBar::Register> {
        IommuBar::BASE.val((self.get() >> IommuBar::BASE.shift) as u32)
    }

    /// The base in the BAR's high dword.
    fn high(self) -> FieldValue<u32, BarHigh::Register> {
        BarHigh::ADDRESS.val((self.get() >> 32) as u32)
    }
}

/// The dwords of the IOMMU capability by their offset in D0F2's
/// configuration space, which is their offset in its SMN alias too: the
/// header (D0F2x40), the MMIO BAR (D0F2x44 and x48), the range (D0F2x4c)
/// and miscellaneous information 0 (D0F2x50), each 32-bit.
const HEADER: At<u32, CapHeader::Register> = At::new(CAPABILITY as u32);
const BAR_LOW: At<u32, IommuBar::Register> = At::new(CAPABILITY as u32 + 0x04);
const BAR_HIGH: At<u32, BarHigh::Register> = At::new(CAPABILITY as u32 + 0x08);
const RANGE: At<u32> = At::new(CAPABILITY as u32 + 0x0c);
const MISC: At<u32, IommuMisc::Register> = At::new(CAPABILITY as u32 + 0x10);

/// The 64-bit registers of the MMIO window that the IVRS describes.
mod mmio {
    use fstart_core::mmio::BarReg;

    /// Control, at 0x18.
    pub const CONTROL: BarReg<u64> = BarReg::new(0x0018);
    /// Extended features, at 0x30.
    pub const EFR: BarReg<u64> = BarReg::new(0x0030);
    /// Extended features 2, at 0x1a0.
    pub const EFR2: BarReg<u64> = BarReg::new(0x01a0);
    /// Counter configuration, at 0x4000.
    pub const COUNTER_CONFIG: BarReg<u64> = BarReg::new(0x4000);
}

/// Map the 512 KiB of IOMMU registers of `die` at `base` (outside the PCI
/// windows so nothing moves it) and return it, `None` without an IOMMU.
pub fn init_bar<S: Soc, P: ConfigRegionAccess + Copy>(die: &Die<S, P>, base: Base) -> Option<Base> {
    if !Capability::in_smn(die.smn()).map(base, Enable::AfterAddress) {
        fstart_log::error!("IOMMU {}: no IOMMU capability", die.index());
        return None;
    }
    fstart_log::info!("IOMMU {}: MMIO at {}", die.index(), Hex(base.get()));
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

/// The IOMMU of `die` where its BAR decodes it, `None` if the BAR isn't
/// enabled, the die has no IOMMU capability or the window doesn't decode.
///
/// # Safety
/// An enabled BAR's MMIO window is identity mapped and uncached.
pub unsafe fn read<S: Soc, P: ConfigRegionAccess + Copy>(die: &Die<S, P>) -> Option<Iommu> {
    let capability = Capability::in_smn(die.smn());
    let Bar::Enabled(base) = capability.bar() else {
        return None;
    };
    let values = |header: u32, efr| {
        fstart_log::debug!(
            "IOMMU {}: capability {} EFR {}",
            die.index(),
            Hex(header.into()),
            Hex(efr)
        );
    };
    // SAFETY: the window an enabled BAR decodes, per the caller.
    match unsafe { capability.capture(base, Width::Qword) } {
        Ok(iommu) => {
            values(iommu.capability, iommu.efr);
            Some(iommu)
        }
        Err(Missing::Window { header }) => {
            values(header, u64::MAX);
            fstart_log::error!("IOMMU {}: MMIO doesn't decode", die.index());
            None
        }
        Err(Missing::Capability) => {
            fstart_log::error!("IOMMU {}: no IOMMU capability", die.index());
            None
        }
    }
}

/// Why a function's IOMMU can't be described.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    /// The function has no IOMMU capability: a hidden D0F2 reads all ones.
    Capability,
    /// The capability is there, with this header, but its MMIO window
    /// doesn't decode: the EFR reads all ones.
    Window { header: u32 },
}

/// How the 64-bit registers of the IOMMU's MMIO window are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Width {
    /// One 64-bit access each.
    Qword,
    /// The low dword, then the high one.
    Dword,
}

impl Width {
    fn read(self, window: MmioWindow, register: BarReg<u64>) -> u64 {
        match self {
            Self::Qword => window.reg(register).get(),
            Self::Dword => {
                let low = window.read32(register.offset());
                let high = window.read32(register.offset() + 4);
                u64::from(low) | u64::from(high) << 32
            }
        }
    }
}

/// When a sequence that decodes the MMIO window sets the BAR's enable bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enable {
    /// In a second write of the low dword, after the one with the address.
    AfterAddress,
    /// In the one write of the low dword, with the address.
    WithAddress,
}

/// The IOMMU capability of a die: D0F2's configuration space as a window,
/// the function's own ([`Capability::on_bus`]) or its SMN alias
/// ([`Capability::in_smn`]).
pub struct Capability<W> {
    function: W,
}

impl<P: ConfigRegionAccess> Capability<ConfigWindow<P>> {
    /// The capability of function 2 of device 0 on root bus `bus` of
    /// `segment`, in its own configuration space.
    ///
    /// # Safety
    /// `segment:bus` is the root bus of an AMD IOHC and the caller owns
    /// D0F2's IOMMU capability registers while this value is used.
    pub const unsafe fn on_bus(pci: P, segment: u16, bus: u8) -> Self {
        let function = fstart_pci::address(segment, bus, fstart_pci::devfn(0, 2));
        Self {
            // SAFETY: D0F2's configuration space, of which only the
            // capability's dwords are accessed; the caller's.
            function: unsafe { ConfigWindow::new(pci, function) },
        }
    }
}

impl<S: SmnAccess> Capability<SmnWindow<S>> {
    /// The capability of the IOMMU of `smn`'s die, NBIO or IOS through the
    /// SMN alias of D0F2's configuration space.
    pub fn in_smn(smn: S) -> Self {
        Self {
            // SAFETY: whoever made the SMN view owns its index/data pair,
            // and only the capability's dwords are accessed.
            function: unsafe { SmnWindow::new(smn, L2_CONFIG) },
        }
    }
}

/// What the BAR holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bar {
    /// No address: the reset state, a fused-off IOMMU, or an enable bit
    /// over address zero, where no window decodes.
    Unplaced,
    /// An address the MMIO window isn't decoded at yet.
    Placed(Base),
    /// The address the MMIO window is decoded at.
    Enabled(Base),
}

impl<W: Window> Capability<W> {
    /// What the BAR holds: the low dword, then the high one.
    pub fn bar(&self) -> Bar {
        let low = self.function.at(BAR_LOW).extract();
        let high = self.function.at(BAR_HIGH).read(BarHigh::ADDRESS);
        let address =
            u64::from(high) << 32 | u64::from(low.read(IommuBar::BASE)) << IommuBar::BASE.shift;
        match (Base::new(address), low.is_set(IommuBar::ENABLE)) {
            (None, _) => Bar::Unplaced,
            (Some(base), false) => Bar::Placed(base),
            (Some(base), true) => Bar::Enabled(base),
        }
    }

    /// Give the BAR `base` without decoding the MMIO window there: the
    /// high dword, then the low one.
    pub fn place(&self, base: Base) {
        self.function.at(BAR_HIGH).write(base.high());
        self.function.at(BAR_LOW).write(base.low());
    }

    /// Decode the MMIO window where the BAR was placed. `false`, and no
    /// write, if it holds no address.
    pub fn enable(&self) -> bool {
        if self.bar() == Bar::Unplaced {
            return false;
        }
        self.function.at(BAR_LOW).modify(IommuBar::ENABLE::SET);
        true
    }

    /// Decode the MMIO window at `base`: the high dword, then the low one
    /// with the enable bit as `enable` says. `false`, and no write, if the
    /// function has no IOMMU capability.
    pub fn map(&self, base: Base, enable: Enable) -> bool {
        if self.function.at(HEADER).read(CapHeader::ID) != CAPABILITY_ID {
            return false;
        }
        let low = self.function.at(BAR_LOW);
        self.function.at(BAR_HIGH).write(base.high());
        if enable == Enable::AfterAddress {
            low.write(base.low());
        }
        low.write(base.low() + IommuBar::ENABLE::SET);
        true
    }

    /// What the IVRS describes of the IOMMU whose MMIO window is at `base`:
    /// the header, range and miscellaneous information 0 registers, then
    /// the MMIO registers in accesses of `width`, or what of the IOMMU is
    /// missing.
    ///
    /// # Safety
    /// `base` is the IOMMU's enabled register window, identity mapped and
    /// uncached.
    pub unsafe fn capture(&self, base: Base, width: Width) -> Result<Iommu, Missing> {
        let header = self.function.at(HEADER).extract();
        if header.read(CapHeader::ID) != CAPABILITY_ID {
            return Err(Missing::Capability);
        }
        let range = self.function.at(RANGE).get();
        let misc = self.function.at(MISC).get();
        // SAFETY: the caller's contract.
        let window = unsafe { MmioWindow::new(base.get() as usize, MMIO_SIZE as u32) };
        let iommu = Iommu {
            base: base.get(),
            capability: header.get(),
            range,
            misc,
            control: width.read(window, mmio::CONTROL),
            efr: width.read(window, mmio::EFR),
            efr2: width.read(window, mmio::EFR2),
            counter_config: width.read(window, mmio::COUNTER_CONFIG),
        };
        if iommu.efr == u64::MAX {
            return Err(Missing::Window {
                header: iommu.capability,
            });
        }
        Ok(iommu)
    }
}

/// L1 offset whose bit 4 Milan's SNP policy clears (unnamed).
const L1_0DC: SmnAddr = 0xdc;

impl<P: ConfigRegionAccess + Clone> Nbio<P> {
    /// The L1 instances of this NBIO.
    pub fn iommu_l1s(&self) -> [SmnAddr; 4] {
        let l1 = match self.generation {
            Silicon::Zp => L1_ZP,
            Silicon::Ssp | Silicon::Gn | Silicon::Mts | Silicon::Vmr => L1_SSP,
        };
        l1.map(|a| self.at(a))
    }

    /// The IOMMU-PEI direct steps after the IOMMU table: EFR shadow XT/GA
    /// (Rome PCD 0xE, Milan PCD 0x2C), Milan's SNP/GAM bits, CP control and
    /// per-NBIO enable (NBIO_SMU §3.7, `gn.iommu_snp_bits`,
    /// `gn.iommu_enable_pcds`).
    pub fn iommu_post_table(&self, policy: &NbioPolicy) {
        if matches!(self.generation, Silicon::Mts | Silicon::Vmr) {
            // AmdNbioIOMMUSSPPei fd022ae6-cf36-42f8-e360-2309237257b9,
            // MSI 0x09e02a4c. AM4 updates both bits through D0F2's PCI
            // config space, clearing them when PCD 0x3b7 is 1 (default).
            // SAFETY: this is D0F2 of the root bus, owned by NBIO init.
            let efr = unsafe {
                fstart_pci::ConfigRegister::<_, EfrShadow0::Register>::new(
                    self.pci_ref(),
                    self.function(0, 2),
                    0x80,
                )
            };
            let live = efr.get();
            if live != u32::MAX {
                let enabled = u32::from(policy.iommu_xt_ga(self.generation));
                efr.set((EfrShadow0::XT.val(enabled) + EfrShadow0::GA.val(enabled)).modify(live));
            }
            return;
        }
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

    /// What the IVRS describes of this NBIO's IOMMU where its BAR decodes
    /// it: the base from the SMN alias, the capability from D0F2 and the
    /// MMIO registers a dword at a time. `None` if the BAR isn't enabled,
    /// D0F2 has no IOMMU capability or the window doesn't decode.
    ///
    /// # Safety
    /// An enabled BAR's MMIO window is identity mapped and uncached.
    pub unsafe fn capture_iommu(&self) -> Option<Iommu> {
        let Bar::Enabled(base) = Capability::in_smn(self).bar() else {
            return None;
        };
        // SAFETY: D0F2 of this NBIO's root bus (constructor contract).
        let capability = unsafe { Capability::on_bus(&self.pci, self.smn.segment(), self.bus()) };
        // SAFETY: the window an enabled BAR decodes, per the caller.
        unsafe { capability.capture(base, Width::Dword) }.ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::dies::Pci;

    #[test]
    fn maps_each_die_with_an_iommu_in_its_pool() {
        let [header, low, high] =
            [HEADER.offset, BAR_LOW.offset, BAR_HIGH.offset].map(|at| L2_CONFIG + at);
        let pci = Pci::new(&[0, 0x40], |_| [0; 6]);
        let dies = pci.dies();
        pci.set_smn(0, header, 0x1964_000f);
        pci.set_smn(0, high, 0xdead);
        let base = Base::new(0xfe60_0000);
        assert_eq!(init_bar(&dies[0], base.unwrap()), base);
        assert_eq!(pci.smn(0, low), 0xfe60_0001);
        assert_eq!(pci.smn(0, high), 0);
        // No IOMMU capability: left alone.
        assert_eq!(init_bar(&dies[1], Base::new(0xc000_0000).unwrap()), None);
        assert_eq!(pci.smn(1, low), 0);
        assert_eq!(unsafe { read(&dies[1]) }, None);
    }
}

#[cfg(test)]
mod nbio_tests {
    use super::*;
    use crate::nbio::nbio_tests::nbio;

    #[test]
    fn bar_and_enable() {
        let (m, n) = nbio(Silicon::Ssp, 3, 0x60);
        let capability = Capability::in_smn(&n);
        assert!(!capability.enable());
        let base = Base::new(0xB008_0000).unwrap();
        capability.place(base);
        assert_eq!(capability.bar(), Bar::Placed(base));
        assert!(capability.enable());
        assert_eq!(m.0.borrow().smn[&(0x60, 0x1420_0044)], 0xB008_0001);
        assert_eq!(capability.bar(), Bar::Enabled(base));

        // A fused-off IOMMU (Milan fuse word 0 bit 4: quadrant 1's) takes
        // no access and stays unplaced.
        let (m, mut n) = nbio(Silicon::Gn, 1, 0x20);
        n.fuses = crate::nbio::Fuses { word: [0x10, 0] };
        let capability = Capability::in_smn(&n);
        capability.place(base);
        assert!(!capability.enable());
        let state = m.0.borrow();
        assert!(state.index.is_empty() && state.smn.is_empty());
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
