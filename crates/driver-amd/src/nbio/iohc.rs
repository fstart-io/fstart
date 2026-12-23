// SPDX-License-Identifier: MIT OR Apache-2.0
//! The IOHC of a die (ZP: Zeppelin, Naples; RV: Picasso) or IOD quadrant
//! (SSP: Rome; GN: Milan): the DRAM map it routes by, the MMIO BARs of the
//! NBIO blocks behind it (PSP, SMU, IOAPIC, IOMMU) and its root complex
//! registers, all in SMN, at the same addresses on every Family 17h/19h
//! SoC (names as in the PPR). The addresses are those of IOHC0 / die 0; an
//! SP3 NBIO quadrant relocates them through its [`SmnAccess`].
//!
//! The IOHC steps of an SP3 NBIO on the shared IOHC registers
//! ([`crate::nbio::iohc`], IOHC0 / die addresses that [`Nbio`]'s
//! [`SmnAccess`] moves to its quadrant): TOM/TOM2/TOM3, bus number, bus
//! routes and the SMU/PSP/IOAPIC BARs (NBIO_SMU §3.5, PSP_APOB §3.2).
use super::Nbio;
use crate::cpu::Silicon;
use crate::df::topology::RootBridge;
use crate::smn::{SmnAccess, SmnReg};
use tock_registers::{
    RegisterLongName,
    fields::Field,
    interfaces::{ReadWriteable, Readable, Writeable},
    register_bitfields,
};
use {
    crate::{df::Die, soc::Soc},
    fstart_pci::{ConfigRegionAccess, ConfigRegister},
};

register_bitfields![u32,
    /// NB_TOP_OF_DRAM_SLOT1 (D0F0x90).
    pub TopOfDram [
        /// TOM is exactly 4 GiB (SSP, GN).
        TOM_4G OFFSET(0) NUMBITS(1) [],
        TOM OFFSET(23) NUMBITS(9) []
    ],
    pub NbPciCtrl [
        USB_PME_DISABLE OFFSET(4) NUMBITS(1) [],
        MMIO_ENABLE OFFSET(23) NUMBITS(1) []
    ],
    /// NB_PCI_ARB (D0F0x84), 32 bits.
    pub NbPciArb [
        VGA_HOLE OFFSET(3) NUMBITS(1) []
    ],
    /// CFG_IOHC_PCI.
    pub CfgIohcPci [
        /// Config accesses to D0F2, the IOMMU.
        D0F2_ENABLE OFFSET(0) NUMBITS(1) [],
        /// Fused IOMMU disable.
        IOMMU_DIS OFFSET(31) NUMBITS(1) []
    ],
    pub NbBusNumCntl [
        BUS OFFSET(0) NUMBITS(8) [],
        LAT_MODE OFFSET(8) NUMBITS(1) []
    ],
    pub LowerTopOfDram2 [
        ENABLE OFFSET(0) NUMBITS(1) [],
        /// TOM2[31:23].
        TOM2 OFFSET(23) NUMBITS(9) []
    ],
    /// TOM2[40:32].
    pub UpperTopOfDram2 [TOM2 OFFSET(0) NUMBITS(9) []],
    pub SbLocation [
        PORT OFFSET(0) NUMBITS(16) [],
        CORE OFFSET(16) NUMBITS(16) []
    ],
    pub IohcFeatureCntl [
        /// Hot-plug message device ID enable.
        HP_DEVID_EN OFFSET(0) NUMBITS(1) [],
        P2P OFFSET(1) NUMBITS(2) [
            DropNonMatching = 0,
            ForwardNonMatching = 1,
            ForwardAll = 2,
            Disabled = 3
        ],
        /// ARI support (vendor PCD 0x1d).
        ARI OFFSET(22) NUMBITS(1) []
    ],
    pub TopOfDram3 [
        /// Limit in 4 MiB units.
        LIMIT OFFSET(0) NUMBITS(30) [],
        ENABLE OFFSET(31) NUMBITS(1) []
    ],
    pub NbProgDeviceRemap [DEVFN OFFSET(0) NUMBITS(8) []],
    /// IOHC bridge control, 0x13b31004 + 0x400 × bridge, 32 bits.
    pub IohcBridgeCntl [
        BRIDGE_DIS OFFSET(0) NUMBITS(1) [],
        CFG_DIS OFFSET(2) NUMBITS(1) [],
        CRS_ENABLE OFFSET(18) NUMBITS(1) [],
        /// FchPromontoryGpioPei sets this field for the GPIO aperture;
        /// the individual field semantics are not established.
        PROMONTORY_GPIO_ROUTE OFFSET(23) NUMBITS(9) []
    ],
    pub IohcRbBusRoute [
        BASE OFFSET(0) NUMBITS(8) [],
        LIMIT OFFSET(8) NUMBITS(8) [],
        /// The range is another root bridge's.
        REMOTE OFFSET(31) NUMBITS(1) []
    ],
    /// PSP_BASE_ADDR_LO.
    pub PspBar [
        ENABLE OFFSET(0) NUMBITS(1) [],
        LOCK OFFSET(8) NUMBITS(1) [],
        /// Address bits [31:20].
        BASE OFFSET(20) NUMBITS(12) []
    ],
    /// SMU_BASE_ADDR_LO.
    pub SmuBar [
        ENABLE OFFSET(0) NUMBITS(1) [],
        LOCK OFFSET(1) NUMBITS(1) [],
        /// Address bits [31:20].
        BASE OFFSET(20) NUMBITS(12) []
    ],
    /// IOAPIC_BASE_ADDR_LO.
    pub IoapicBar [
        ENABLE OFFSET(0) NUMBITS(1) [],
        LOCK OFFSET(1) NUMBITS(1) [],
        ADDRESS OFFSET(8) NUMBITS(24) []
    ],
    /// Bits 47:32 of a BAR.
    pub BarHigh [ADDRESS OFFSET(0) NUMBITS(16) []]
];
// NB configuration space (SMN), also D0F0 of the root bus.
pub const NB_PCI_CTRL: SmnReg<NbPciCtrl::Register> = SmnReg::new(0x13b0_004c);
/// Subsystem IDs (D0F0x50 alias).
pub const NB_ADAPTER_ID_W: SmnReg = SmnReg::new(0x13b0_0050);
pub const NB_PCI_ARB: SmnReg<NbPciArb::Register> = SmnReg::new(0x13b0_0084);
/// NB_TOP_OF_DRAM_SLOT1, in the root bus's D0F0 config space
/// ([`top_of_dram_slot1`]).
const NB_TOP_OF_DRAM_SLOT1: u16 = 0x90;
const IOHC_BASE: u32 = 0x13b1_0000;
pub const CFG_IOHC_PCI: SmnReg<CfgIohcPci::Register> = SmnReg::new(IOHC_BASE + 0x034);
pub const NB_BUS_NUM_CNTL: SmnReg<NbBusNumCntl::Register> = SmnReg::new(IOHC_BASE + 0x044);
/// MMIO base above DRAM, address bits 47:16.
pub const NB_MMIOBASE: SmnReg = SmnReg::new(IOHC_BASE + 0x05c);
pub const NB_MMIOLIMIT: SmnReg = SmnReg::new(IOHC_BASE + 0x060);
pub const NB_LOWER_TOP_OF_DRAM2: SmnReg<LowerTopOfDram2::Register> = SmnReg::new(IOHC_BASE + 0x064);
pub const NB_UPPER_TOP_OF_DRAM2: SmnReg<UpperTopOfDram2::Register> = SmnReg::new(IOHC_BASE + 0x068);
pub const SB_LOCATION: SmnReg<SbLocation::Register> = SmnReg::new(IOHC_BASE + 0x07c);
pub const fn nb_prog_device_remap(port: usize) -> SmnReg<NbProgDeviceRemap::Register> {
    SmnReg::new(IOHC_BASE + 0x0c0 + port as u32 * 4)
}
pub const IOHC_FEATURE_CNTL: SmnReg<IohcFeatureCntl::Register> = SmnReg::new(IOHC_BASE + 0x118);
pub const NB_TOP_OF_DRAM3: SmnReg<TopOfDram3::Register> = SmnReg::new(IOHC_BASE + 0x138);
/// Bus routing between the root bridges: entry `rb` of the system's.
pub const fn iohc_rb_bus_route(rb: usize) -> SmnReg<IohcRbBusRoute::Register> {
    SmnReg::new(IOHC_BASE + 0x190 + rb as u32 * 0x14)
}
/// The 16 PCIe bridges of a die each have a bridge control register.
pub const fn iohc_bridge_cntl(bridge: usize) -> SmnReg<IohcBridgeCntl::Register> {
    SmnReg::new(0x13b3_1004 + bridge as u32 * 0x400)
}

/// A 64-bit MMIO BAR in SMN: the low half holds the enable bit and the
/// address bits of `address`, the next register address bits 47:32.
pub struct Bar<R: RegisterLongName> {
    pub low: SmnReg<R>,
    pub high: SmnReg<BarHigh::Register>,
    address: Field<u32, R>,
    enable: Field<u32, R>,
}
impl<R: RegisterLongName> Bar<R> {
    pub const fn new(low: u32, address: Field<u32, R>, enable: Field<u32, R>) -> Self {
        Self {
            low: SmnReg::new(low),
            high: SmnReg::new(low + 4),
            address,
            enable,
        }
    }
    /// Decode the block at `base` below 4 GiB: clear the high half, write
    /// the address, then enable it.
    pub fn map(&self, smn: &impl SmnAccess, base: u32) {
        let address = || self.address.val(base >> self.address.shift);
        smn.reg(self.high).set(0);
        smn.reg(self.low).write(address());
        smn.reg(self.low).write(address() + self.enable.val(1));
    }
    /// The low half of the decoded base, `None` if the BAR isn't enabled.
    /// [`Self::map`] clears the high half.
    pub fn base_below_4g(&self, smn: &impl SmnAccess) -> Option<u32> {
        let low = smn.reg(self.low).extract();
        low.is_set(self.enable)
            .then(|| low.read(self.address) << self.address.shift)
    }
    /// The decoded base, `None` if the BAR isn't enabled. Reads the high
    /// half only for an enabled BAR.
    pub fn base(&self, smn: &impl SmnAccess) -> Option<u64> {
        let low = self.base_below_4g(smn)?;
        Some(u64::from(smn.reg(self.high).read(BarHigh::ADDRESS)) << 32 | u64::from(low))
    }
}

impl Bar<PspBar::Register> {
    /// Map this 1 MiB PSP window at `base` below 4 GiB, enabled and locked,
    /// returning where it decodes. If the PSP already enabled it below 4 GiB,
    /// leaves it alone and returns the existing base. Returns `Err(low)` if
    /// the BAR is locked while it does not decode below 4 GiB: disabled, or
    /// enabled with address bits in its high half.
    pub fn map_or_keep(&self, smn: &impl SmnAccess, base: u32) -> Result<u32, u32> {
        if let Some(decoded) = self.base(smn).and_then(|base| u32::try_from(base).ok()) {
            return Ok(decoded);
        }
        let low = smn.reg(self.low).extract();
        if low.is_set(PspBar::LOCK) {
            return Err(low.get());
        }
        smn.reg(self.high).set(0);
        smn.reg(self.low).write(psp_bar(base));
        Ok(base)
    }
}

pub const PSP_BAR: Bar<PspBar::Register> =
    Bar::new(IOHC_BASE + 0x2e0, PspBar::BASE, PspBar::ENABLE);
pub const SMU_BAR: Bar<SmuBar::Register> =
    Bar::new(IOHC_BASE + 0x2e8, SmuBar::BASE, SmuBar::ENABLE);
pub const IOAPIC_BAR: Bar<IoapicBar::Register> =
    Bar::new(IOHC_BASE + 0x2f0, IoapicBar::ADDRESS, IoapicBar::ENABLE);
/// The PSP and SMU windows are 1 MiB.
pub const PSP_BAR_SIZE: u64 = 1 << 20;
pub const SMU_BAR_SIZE: u64 = 1 << 20;

/// The low half [`map_psp`] programs for `base`.
pub fn psp_bar(base: u32) -> tock_registers::fields::FieldValue<u32, PspBar::Register> {
    PspBar::BASE.val(base >> 20) + PspBar::LOCK::SET + PspBar::ENABLE::SET
}

/// Map the PSP's 1 MiB register window at `base` below 4 GiB, enabled and
/// locked, unless the low half already is. A locked BAR at another address
/// doesn't take the write: `Err` with its low half.
pub fn map_psp(smn: &impl SmnAccess, base: u32) -> Result<(), u32> {
    let bar = smn.reg(PSP_BAR.low).extract();
    let want = psp_bar(base);
    if want.matches_all(bar.get()) {
        return Ok(());
    }
    smn.reg(PSP_BAR.high).set(0);
    smn.reg(PSP_BAR.low).write(want);
    if bar.is_set(PspBar::LOCK) {
        Err(bar.get())
    } else {
        Ok(())
    }
}

/// The DRAM tops: MSR TOP_MEM and, when SYSCFG enables it, TOM2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DramTops {
    pub tom: u64,
    pub tom2: Option<u64>,
}

/// How an IOHC routes DRAM above TOM2's reach (1 TiB): with fixed TOM3
/// and an MMIO window above TOM2 (ZP, RV), with TOM3 (SSP, GN), or with
/// TOM2 ending at the HyperTransport hole and TOM3 from there (PHX).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopStyle {
    MmioWindow,
    Tom3,
    /// AM4 SSP saturates TOM2 for DRAM above 1 TiB. It writes all three
    /// TOM2/TOM3 registers even with no high memory (MSI 0x09e1a22f).
    Am4Tom3,
    /// TOM2 above 1 TiB ends where the HyperTransport hole begins,
    /// FD_0000_0000h, and TOM3 has the DRAM's end; TOM3 is written
    /// either way, disabled without DRAM above the hole. The upper half
    /// of TOM2 goes first and the lower half is written whole. The MMIO
    /// enable of NB_PCI_CTRL is left alone.
    Tom3FromHole,
}

/// AGESA's "TOM2 above 1 TiB" test: TOM2[47:32] > 0x100.
const fn tom2_above_1t(tom2: u64) -> bool {
    tom2 >> 32 > 0x100
}

impl TopStyle {
    /// What TOM2 takes of `tom2`, the top of the DRAM above 4 GiB, and
    /// that top again if DRAM goes on above TOM2's reach.
    const fn split(self, tom2: u64) -> (u64, Option<u64>) {
        const TIB: u64 = 1 << 40;
        match self {
            // TOM2 is all ones.
            Self::MmioWindow | Self::Tom3 if tom2_above_1t(tom2) => (0x1ff_ff80_0000, Some(tom2)),
            // TOM3 counts 4 MiB: a top less than that above 1 TiB is
            // TOM2's.
            Self::Am4Tom3 if tom2 >> 22 > TIB >> 22 => (0x1ff_ff80_0000, Some(tom2)),
            Self::Tom3FromHole if tom2 >> 22 > TIB >> 22 => (0xfd_0000_0000, Some(tom2)),
            _ => (tom2, None),
        }
    }
}

/// The top of DRAM register (D0F0x90, 32-bit) of the host bridge `root`.
///
/// # Safety
/// `root` is the host bridge of an AMD IOHC and the caller owns its top of
/// DRAM register while the value is used.
pub const unsafe fn top_of_dram_slot1<P: ConfigRegionAccess>(
    pci: P,
    root: fstart_pci::PciAddress,
) -> ConfigRegister<P, TopOfDram::Register> {
    // SAFETY: an aligned dword of the host bridge, the caller's.
    unsafe { ConfigRegister::new(pci, root, NB_TOP_OF_DRAM_SLOT1) }
}

/// Tell an IOHC about the DRAM map and the MMIO above it
/// (`GnbSetTom{ZP,RV,SSP,GN}`): TOM, TOM2 and TOM3 or the MMIO window.
/// `slot1` is [`top_of_dram_slot1`] of the IOHC's host bridge.
pub fn set_tom(
    smn: &impl SmnAccess,
    slot1: &impl ReadWriteable<T = u32, R = TopOfDram::Register>,
    tops: DramTops,
    style: TopStyle,
) {
    let tom = TopOfDram::TOM.val((tops.tom >> 23) as u32);
    slot1.modify(match style {
        TopStyle::MmioWindow | TopStyle::Tom3FromHole | TopStyle::Am4Tom3 => tom,
        TopStyle::Tom3 => tom + TopOfDram::TOM_4G.val((tops.tom == 1 << 32) as u32),
    });
    let split = tops
        .tom2
        // A TOM2 below its own unit of 8 MiB is none: both halves stay.
        .filter(|&tom2| style != TopStyle::Tom3FromHole || tom2 >> 23 != 0)
        .map(|tom2| style.split(tom2));
    if style == TopStyle::Am4Tom3 && split.is_none() {
        smn.reg(NB_LOWER_TOP_OF_DRAM2)
            .modify(LowerTopOfDram2::TOM2.val(0) + LowerTopOfDram2::ENABLE::CLEAR);
        smn.reg(NB_UPPER_TOP_OF_DRAM2)
            .modify(UpperTopOfDram2::TOM2.val(0));
    }
    if let Some((tom2, _)) = split {
        let lower = LowerTopOfDram2::TOM2.val((tom2 >> 23) as u32) + LowerTopOfDram2::ENABLE::SET;
        let upper = UpperTopOfDram2::TOM2.val((tom2 >> 32) as u32);
        match style {
            TopStyle::MmioWindow | TopStyle::Tom3 | TopStyle::Am4Tom3 => {
                smn.reg(NB_LOWER_TOP_OF_DRAM2).modify(lower);
                smn.reg(NB_UPPER_TOP_OF_DRAM2).modify(upper);
            }
            TopStyle::Tom3FromHole => {
                smn.reg(NB_UPPER_TOP_OF_DRAM2).modify(upper);
                smn.reg(NB_LOWER_TOP_OF_DRAM2).write(lower);
            }
        }
    }
    // DRAM above TOM2's reach is decoded by TOM3 or the MMIO base.
    let beyond = split.and_then(|(_, beyond)| beyond);
    let tom3 = |top: u64| TopOfDram3::ENABLE::SET + TopOfDram3::LIMIT.val(((top - 1) >> 22) as u32);
    match style {
        TopStyle::MmioWindow => {
            // The fixed ZP values; the donor ORs bit 30 from an
            // uninitialised stack word (hazard), 0x83ffffff is the intended
            // value.
            smn.reg(NB_TOP_OF_DRAM3).set(0x83ff_ffff);
            // The MMIO base in 64-KiB units: 1 TiB, or above the DRAM.
            smn.reg(NB_MMIOBASE)
                .set(beyond.map_or(0x0100_0000, |top| (((top - 1) >> 16) + 1) as u32));
            smn.reg(NB_MMIOLIMIT).set(0x7fff_ffff);
        }
        TopStyle::Tom3 => {
            if let Some(top) = beyond {
                smn.reg(NB_TOP_OF_DRAM3).write(tom3(top));
            }
        }
        TopStyle::Tom3FromHole | TopStyle::Am4Tom3 => smn
            .reg(NB_TOP_OF_DRAM3)
            .write(beyond.map_or(TopOfDram3::LIMIT.val(0), tom3)),
    }
    if style != TopStyle::Tom3FromHole {
        smn.reg(NB_PCI_CTRL).modify(NbPciCtrl::MMIO_ENABLE::SET);
    }
}

/// Tell the IOHC of a die about the DRAM map and the MMIO above 4 GiB.
/// `top_mem` is TOP_MEM (MSR C001_001A), `top_mem2` TOP_MEM2 if SYSCFG
/// enables it.
pub fn dram_map<S: Soc, P: ConfigRegionAccess + Copy>(
    die: &Die<S, P>,
    top_mem: u32,
    top_mem2: Option<u64>,
) {
    // A zero TOM2 leaves both TOM2 registers alone, as AGESA does.
    let tops = DramTops {
        tom: top_mem.into(),
        tom2: top_mem2.filter(|&tom2| tom2 != 0),
    };
    let smn = die.smn();
    // SAFETY: D0F0 of the die's root bus; exclusivity is the `Die` contract.
    let slot1 = unsafe { top_of_dram_slot1(die.pci(), smn.root()) };
    set_tom(&smn, &slot1, tops, TopStyle::MmioWindow);
    fstart_log::debug!(
        "IOHC {}: TOM {} TOM2 {}",
        die.index(),
        fstart_log::Hex(top_mem.into()),
        fstart_log::Hex(top_mem2.unwrap_or(0))
    );
}

impl<P: ConfigRegionAccess + Clone> Nbio<P> {
    /// Program TOM, TOM2 and TOM3 (and Naples' MMIO base/limit) on this NBIO
    /// (`GnbSetTom{ZP,SSP,GN}`, NBIO_SMU §3.5, ../sp4r2 NBIO_BASE_ZP §3.5).
    /// AGESA does this on every NBIO without an S3 script.
    pub fn set_tom(&self, tops: DramTops) {
        // SAFETY: D0F0x90 of this NBIO's host bridge (constructor contract).
        let slot1 = unsafe { top_of_dram_slot1(&self.pci, self.smn.root()) };
        let style = match self.generation {
            Silicon::Zp => TopStyle::MmioWindow,
            Silicon::Ssp | Silicon::Gn => TopStyle::Tom3,
            Silicon::Mts | Silicon::Vmr => TopStyle::Am4Tom3,
        };
        crate::nbio::iohc::set_tom(self, &slot1, tops, style);
    }

    /// `NB_BUS_NUM_CNTL = EN | bus` (NBIO_SMU §3.5 IOAPIC step).
    pub fn set_bus_number(&self) {
        self.reg(NB_BUS_NUM_CNTL)
            .write(NbBusNumCntl::LAT_MODE::SET + NbBusNumCntl::BUS.val(self.bus() as u32));
    }

    /// The bus route table after DXIO (Rome `ffdff8c8` -> `ffdff045`,
    /// Milan and Naples the same): entry `j` is the `j`-th root bridge in
    /// physical order (the GNB handle InstanceId) with its bus range,
    /// REMOTE unless it is this NBIO. The donor writes bits 30:16 from an
    /// uninitialised stack word; they are 0 here.
    pub fn set_bus_routes(&self, root_bridges: &[RootBridge]) {
        root_bridges.iter().enumerate().for_each(|(j, rb)| {
            let remote = (rb.socket, rb.index) != (self.socket, self.index);
            self.reg(iohc_rb_bus_route(j)).write(
                IohcRbBusRoute::BASE.val(rb.bus_base as u32)
                    + IohcRbBusRoute::LIMIT.val(rb.bus_limit as u32)
                    + IohcRbBusRoute::REMOTE.val(remote as u32),
            );
        });
    }

    /// Hide the IOMMU (D0F2) when the policy disables it.
    pub fn disable_iommu(&self) {
        self.reg(CFG_IOHC_PCI)
            .modify(CfgIohcPci::D0F2_ENABLE::CLEAR);
    }

    /// The SMU BAR, if enabled.
    pub fn smu_bar(&self) -> Option<u64> {
        SMU_BAR.base(self)
    }

    /// Place the SMU BAR at `base` (1 MiB aligned, from the NBIO's non-PCI
    /// MMIO window) unless the BAR already holds an address; then enable and
    /// lock it. Returns whether it was written. Rome/Milan do this on every
    /// NBIO; Naples never does (NBIO_SMU §3.5, `nbio.smu_bar`).
    pub fn set_smu_bar(&self, base: u64) -> bool {
        debug_assert_eq!(base % SMU_BAR_SIZE, 0);
        let lo = self.reg(SMU_BAR.low);
        let hi = self.reg(SMU_BAR.high);
        if lo.get() != 0 || hi.get() != 0 {
            return false;
        }
        let low = SmuBar::BASE.val((base >> 20) as u32 & 0xfff);
        let high = BarHigh::ADDRESS.val((base >> 32) as u32);
        if matches!(self.generation, Silicon::Mts | Silicon::Vmr) {
            // AmdNbioBaseSspPei 0x09e1ca50: each low-dword step pairs
            // with a high-dword write, including the final lock.
            for low in [
                low,
                low + SmuBar::ENABLE::SET,
                low + SmuBar::ENABLE::SET + SmuBar::LOCK::SET,
            ] {
                lo.write(low);
                hi.write(high);
            }
        } else {
            hi.write(high);
            lo.write(low);
            lo.modify(SmuBar::ENABLE::SET);
            lo.modify(SmuBar::LOCK::SET);
        }
        true
    }

    /// The PSP BAR, if enabled.
    pub fn psp_bar(&self) -> Option<u64> {
        PSP_BAR.base(self)
    }

    /// Place the PSP BAR (1 MiB) at `base` with enable and lock, unless it
    /// is already enabled. Rome/Milan: on IOHC0 of each socket; Naples: on
    /// each die (die 0 of socket 0 in PEI, PSP_APOB §3.2). Returns whether
    /// it was written. The caller also loads `PSP_ADDR` (MSR C001_10A2) on
    /// every thread of the socket/die.
    pub fn set_psp_bar(&self, base: u64) -> bool {
        debug_assert_eq!(base % PSP_BAR_SIZE, 0);
        let lo = self.reg(PSP_BAR.low);
        if lo.is_set(PspBar::ENABLE) {
            return false;
        }
        let low =
            PspBar::BASE.val((base >> 20) as u32 & 0xfff) + PspBar::LOCK::SET + PspBar::ENABLE::SET;
        let high = self.reg(PSP_BAR.high);
        let high_bits = BarHigh::ADDRESS.val((base >> 32) as u32);
        if matches!(self.generation, Silicon::Mts | Silicon::Vmr) {
            // The AM4 PSP initializer programs the low dword first for
            // its below-4GiB window. For a high allocation, program the
            // high dword first to avoid decoding at the wrong address.
            if base >> 32 == 0 && high.read(BarHigh::ADDRESS) == 0 {
                lo.write(low);
                high.write(high_bits);
            } else {
                high.write(high_bits);
                lo.write(low);
            }
        } else {
            high.write(high_bits);
            lo.write(low);
        }
        true
    }

    /// The NBIO IOAPIC base, if enabled.
    pub fn ioapic_bar(&self) -> Option<u64> {
        IOAPIC_BAR.base(self)
    }

    /// Place the NBIO IOAPIC at `base` (256-byte aligned, inside the root
    /// bridge's MMIO window): high, low, then enable — the AGESA PCD order
    /// (`gn.ioapic_bar_pcd`).
    pub fn set_ioapic_bar(&self, base: u64) {
        let lo = self.reg(IOAPIC_BAR.low);
        self.reg(IOAPIC_BAR.high)
            .write(BarHigh::ADDRESS.val((base >> 32) as u32));
        lo.write(IoapicBar::ADDRESS.val((base >> 8) as u32 & 0xff_ffff));
        lo.modify(IoapicBar::ENABLE::SET);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smn::testing::SmnSpace;

    fn tom(style: TopStyle, tops: DramTops) -> (SmnSpace, u32) {
        let space = SmnSpace::default();
        let slot1 = tock_registers::registers::InMemoryRegister::new(0);
        set_tom(&space.smn(), &slot1, tops, style);
        (space, slot1.get())
    }

    #[test]
    fn tom2_below_and_above_1t_with_the_mmio_window() {
        // 32 GiB: TOM2 in the IOHC, MMIO from 1 TiB up.
        let (space, slot1) = tom(
            TopStyle::MmioWindow,
            DramTops {
                tom: 0xc000_0000,
                tom2: Some(0x8_0000_0000),
            },
        );
        assert_eq!(slot1, 0xc000_0000);
        assert_eq!(space.get(NB_LOWER_TOP_OF_DRAM2), 1);
        assert_eq!(space.get(NB_UPPER_TOP_OF_DRAM2), 8);
        assert_eq!(space.get(NB_TOP_OF_DRAM3), 0x83ff_ffff);
        assert_eq!(space.get(NB_MMIOBASE), 0x0100_0000);
        assert_eq!(space.get(NB_MMIOLIMIT), 0x7fff_ffff);
        assert_eq!(space.get(NB_PCI_CTRL), 1 << 23);
        // Exactly 1 TiB still fits TOM2.
        let (space, _slot1) = tom(
            TopStyle::MmioWindow,
            DramTops {
                tom: 0xc000_0000,
                tom2: Some(1 << 40),
            },
        );
        assert_eq!(space.get(NB_UPPER_TOP_OF_DRAM2), 0x100);
        // Above: TOM2 stops at the hole, the MMIO base above TOM2.
        let (space, _slot1) = tom(
            TopStyle::MmioWindow,
            DramTops {
                tom: 0xc000_0000,
                tom2: Some(0x101_0000_0000),
            },
        );
        assert_eq!(space.get(NB_LOWER_TOP_OF_DRAM2), 0xff80_0001);
        assert_eq!(space.get(NB_UPPER_TOP_OF_DRAM2), 0x1ff);
        assert_eq!(space.get(NB_MMIOBASE), 0x0101_0000);
        // No TOM2.
        let (space, _slot1) = tom(
            TopStyle::MmioWindow,
            DramTops {
                tom: 0xc000_0000,
                tom2: None,
            },
        );
        assert_eq!(space.get(NB_LOWER_TOP_OF_DRAM2), 0);
        assert_eq!(space.get(NB_MMIOBASE), 0x0100_0000);
    }

    #[test]
    fn tom2_below_and_above_1t_with_tom3() {
        let (space, _slot1) = tom(
            TopStyle::Tom3,
            DramTops {
                tom: 0x8000_0000,
                tom2: Some(0x80_5000_0000),
            },
        );
        assert_eq!(space.get(NB_LOWER_TOP_OF_DRAM2), 0x5000_0001);
        assert_eq!(space.get(NB_UPPER_TOP_OF_DRAM2), 0x80);
        assert_eq!(space.get(NB_TOP_OF_DRAM3), 0);
        assert_eq!(space.get(NB_MMIOBASE), 0);
        assert_eq!(space.get(NB_PCI_CTRL), 1 << 23);
        let (space, slot1) = tom(
            TopStyle::Tom3,
            DramTops {
                tom: 1 << 32,
                tom2: Some(0x200_0000_0000),
            },
        );
        assert_eq!(slot1, 1, "4 GiB: TOM 0, TOM_4G");
        assert_eq!(space.get(NB_LOWER_TOP_OF_DRAM2), 0xff80_0001);
        assert_eq!(space.get(NB_UPPER_TOP_OF_DRAM2), 0x1ff);
        assert_eq!(space.get(NB_TOP_OF_DRAM3), 0x8000_0000 | 0x7_ffff);
    }

    #[test]
    fn bars_map_high_half_address_then_enable() {
        let space = SmnSpace::default();
        let smn = space.smn();
        space.set(IOAPIC_BAR.high, 0xdead);
        assert_eq!(IOAPIC_BAR.base(&smn), None);
        IOAPIC_BAR.map(&smn, 0xfec0_1000);
        assert_eq!(space.get(IOAPIC_BAR.low), 0xfec0_1001);
        assert_eq!(IOAPIC_BAR.base(&smn), Some(0xfec0_1000));

        // Locked elsewhere: reported; right already: left alone.
        space.set(PSP_BAR.low, 0xd010_0101);
        space.set(PSP_BAR.high, 0xdead);
        assert_eq!(map_psp(&smn, 0xd010_0000), Ok(()));
        assert_eq!(space.get(PSP_BAR.high), 0xdead);
        assert_eq!(map_psp(&smn, 0xfd10_0000), Err(0xd010_0101));
        assert_eq!(space.get(PSP_BAR.low), 0xfd10_0101);
        assert_eq!(PSP_BAR.base_below_4g(&smn), Some(0xfd10_0000));

        // map_or_keep: keeps an already-enabled window, maps an unmapped one,
        // and rejects a locked-disabled window.
        let ccp = Bar::new(0x13b1_02d8, PspBar::BASE, PspBar::ENABLE);
        assert_eq!(ccp.map_or_keep(&smn, 0xfd10_0000), Ok(0xfd10_0000));
        assert_eq!(space.get(ccp.low), 0xfd10_0101);
        assert_eq!(ccp.map_or_keep(&smn, 0xfe10_0000), Ok(0xfd10_0000));
        space.set(ccp.low, 0x0000_0100);
        assert_eq!(ccp.map_or_keep(&smn, 0xfd10_0000), Err(0x0000_0100));
    }
}

#[cfg(test)]
mod nbio_tests {
    use super::*;
    use crate::nbio::iohc::{
        NB_LOWER_TOP_OF_DRAM2, NB_MMIOBASE, NB_PCI_CTRL, NB_TOP_OF_DRAM3, NB_UPPER_TOP_OF_DRAM2,
    };
    use crate::nbio::nbio_tests::nbio;
    use crate::smn::{SmnAddr, SmnReg};

    fn smn<R: tock_registers::RegisterLongName>(
        model: &crate::smn::model::Model,
        bus: u8,
        reg: SmnReg<R>,
        quadrant: u32,
    ) -> u32 {
        let addr: SmnAddr = reg.address() + (quadrant << 20);
        model.0.borrow().smn.get(&(bus, addr)).copied().unwrap_or(0)
    }

    #[test]
    fn tom_sp3_below_and_above_1t() {
        let (m, n) = nbio(Silicon::Gn, 1, 0x20);
        n.set_tom(DramTops {
            tom: 0x8000_0000,
            tom2: Some(0x80_5000_0000),
        });
        assert_eq!(smn(&m, 0x20, NB_LOWER_TOP_OF_DRAM2, 1), 0x5000_0001);
        assert_eq!(smn(&m, 0x20, NB_UPPER_TOP_OF_DRAM2, 1), 0x80);
        assert_eq!(smn(&m, 0x20, NB_TOP_OF_DRAM3, 1), 0);
        assert_eq!(smn(&m, 0x20, NB_PCI_CTRL, 1), 1 << 23);

        let (m, n) = nbio(Silicon::Ssp, 0, 0);
        m.0.borrow_mut().config.insert((0, 0, 0, 0x90), 0);
        n.set_tom(DramTops {
            tom: 1 << 32,
            tom2: Some(0x200_0000_0000),
        });
        assert_eq!(
            m.0.borrow().config[&(0, 0, 0, 0x90)],
            1,
            "4 GiB: TOM 0, bit 32"
        );
        assert_eq!(smn(&m, 0, NB_LOWER_TOP_OF_DRAM2, 0), 0xFF80_0001);
        assert_eq!(smn(&m, 0, NB_UPPER_TOP_OF_DRAM2, 0), 0x1FF);
        assert_eq!(smn(&m, 0, NB_TOP_OF_DRAM3, 0), 0x8000_0000 | 0x7_FFFF);
    }

    #[test]
    fn bus_routes() {
        // Bench order: IOMS 0..3 own buses c0, 80, 40, 00.
        let rbs: [RootBridge; 4] = core::array::from_fn(|i| RootBridge {
            socket: 0,
            segment: 0,
            index: i as u8,
            fabric_id: 0x18 + i as u16,
            bus_base: 0xC0 - 0x40 * i as u8,
            bus_limit: 0xFF - 0x40 * i as u8,
            primary: i == 3,
        });
        let (m, n) = nbio(Silicon::Ssp, 1, 0x80);
        n.set_bus_routes(&rbs);
        assert_eq!(smn(&m, 0x80, iohc_rb_bus_route(0), 1), 1 << 31 | 0xFFC0);
        assert_eq!(smn(&m, 0x80, iohc_rb_bus_route(1), 1), 0xBF80, "own entry");
        assert_eq!(smn(&m, 0x80, iohc_rb_bus_route(3), 1), 1 << 31 | 0x3F00);
    }

    #[test]
    fn tom_naples() {
        let (m, n) = nbio(Silicon::Zp, 2, 0x30);
        m.0.borrow_mut().config.insert((0x30, 0, 0, 0x90), 0);
        n.set_tom(DramTops {
            tom: 0xC000_0000,
            tom2: Some(0x2_4000_0000),
        });
        assert_eq!(m.0.borrow().config[&(0x30, 0, 0, 0x90)], 0xC000_0000);
        assert_eq!(smn(&m, 0x30, NB_TOP_OF_DRAM3, 0), 0x83FF_FFFF);
        assert_eq!(smn(&m, 0x30, NB_MMIOBASE, 0), 0x0100_0000);
        assert_eq!(smn(&m, 0x30, NB_UPPER_TOP_OF_DRAM2, 0), 2);
    }

    #[test]
    fn bars() {
        let (m, n) = nbio(Silicon::Ssp, 2, 0x40);
        assert!(n.set_smu_bar(0x1_2340_0000));
        assert!(!n.set_smu_bar(0x1_2350_0000), "kept when set");
        assert_eq!(smn(&m, 0x40, SMU_BAR.low, 2), 0x2340_0003);
        assert_eq!(n.smu_bar(), Some(0x1_2340_0000));
        assert!(n.set_psp_bar(0xF100_0000));
        assert_eq!(smn(&m, 0x40, PSP_BAR.low, 2), 0xF100_0101);
        n.set_ioapic_bar(0xC000_1000);
        assert_eq!(n.ioapic_bar(), Some(0xC000_1000));
    }
}

/// SB location (Rome `ffdf22f5`, Siena AmdNbioBaseInit `ffa31ef5`): the
/// NBIO with the FCH copies `IOHC::SB_LOCATION` to its IOMMU L1 (IOAGR) and
/// L2; every other NBIO clears it.
pub fn set_sb_location(nbio: &impl SmnAccess, fch: bool) {
    use super::iommu::{L1_SSP, L2_SB_LOCATION, l1_sb_location};
    let sb = nbio.reg(SB_LOCATION);
    if fch {
        let value = sb.get();
        nbio.reg(l1_sb_location(L1_SSP[3])).set(value);
        nbio.reg(L2_SB_LOCATION).set(value);
    } else {
        sb.set(0);
    }
}
