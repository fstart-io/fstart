// SPDX-License-Identifier: MIT OR Apache-2.0
//! The PCIe core and port registers programmed around MPIO's phases on
//! the Phoenix die. The controller's phases run the first three:
//!
//! - `remap`: the bridges' devfns, after map;
//! - `before_configure`: per board port, equalization, loopback, the
//!   compliance pass and lane power, and its Data Link Feature straps
//!   (`dlf_straps`);
//! - `after_configure`: DPC status, bit 15 of the port's 0x600,
//!   completion timeout errors ignored;
//! - [`after_training`], the SoC's once it has the root bridge's buses:
//!   the cores and trained ports, the clock request lines' routes to the
//!   ports, the root bridge's bus range and ARI, the bridges' interrupt
//!   routes and visibility.
//!
//! The registers the other dies' sequences share are
//! [`crate::nbio::pcie`]'s and [`crate::dxio::ports`]'s. The ones below
//! are those only this die's sequences program; a field without a public
//! name is named by its bits.
use super::{Binding, ClockRequest, MAX_PORTS, NATIVE_DEVFNS, PORTS_PER_WRAPPER, WRAPPERS, strap};
use crate::dxio::ports::{
    self, CFG_PCIE_CAP, CFG_SLOT_CAP, CFG_SLOT_CTL, CORE_CI_CTL, LC_CTL4, LC_STATE0, LC_TRAIN_CTL,
    TX_ID,
};
use crate::nbio::{
    ioapic::{BridgeRouting, Route, br_interrupt_routing},
    iohc, pcie,
};
use crate::smn::{Smn, SmnReg};
use fstart_pci::{
    ConfigRegionAccess, ConfigRegister, PCI_EXT_CAP_ID_L1SS, PCI_L1SS_CAP, PCI_L1SS_CAPABILITIES,
    PciAddress, PciEcam,
};
use tock_registers::{
    fields::{Field, FieldValue},
    interfaces::{ReadWriteable, Readable, Writeable},
    register_bitfields,
};

register_bitfields![u32,
    /// Port 0x2d4, 32 bits: LC_CNTL3.
    LcCntl3 [
        BIT12 OFFSET(12) NUMBITS(1) [],
        BIT14 OFFSET(14) NUMBITS(1) []
    ],
    /// Port 0x318, 32 bits: LC_L1_PM_SUBSTATE.
    LcL1PmSubstate [
        /// CLKREQ# is filtered.
        LC_CLKREQ_FILTER_EN OFFSET(5) NUMBITS(1) [],
        /// T_POWER_ON is the FCH's copy.
        LC_TPWRON_FCH_COPY OFFSET(13) NUMBITS(2) [],
        /// The PHY is power gated dynamically.
        LC_DYN_PHY_PG OFFSET(27) NUMBITS(1) []
    ],
    /// Port 0x320, 32 bits: LC_L1_PM_SUBSTATE2, the SMN address of the
    /// register of the port's CLK_REQ# line in the FCH.
    LcL1PmSubstate2 [
        FCH_CLKREQ OFFSET(0) NUMBITS(32) []
    ],
    /// Port 0x378, 32 bits.
    Port378 [
        /// Loopback waits for every active lane.
        LOOPBACK_WAIT_ALL_LANES OFFSET(1) NUMBITS(1) [],
        BIT18 OFFSET(18) NUMBITS(1) []
    ],
    /// Port 0x390 (8 GT/s) and 0x394 (16 GT/s), 32 bits: equalization.
    LcEqCntl [
        SEARCH_MODE OFFSET(2) NUMBITS(2) [],
        DISABLE_PHASE23 OFFSET(6) NUMBITS(1) [],
        BYPASS_PHASE3 OFFSET(9) NUMBITS(1) []
    ],
    /// Port 0x414, 32 bits: LC_SPEED_CNTL.
    LcSpeedCntl [
        /// The port changes speed on its own.
        AUTO_SPEED_CHANGE_EN OFFSET(12) NUMBITS(1) []
    ],
    /// Port 0x600, 32 bits.
    Port600 [
        BIT15 OFFSET(15) NUMBITS(1) [],
        ALLOW_COMPLIANCE_PASS OFFSET(20) NUMBITS(1) []
    ],
    /// Core 0x4c0, 32 bits: PCIE_PGMST_CNTL, with 0x4c4, 0x460 and 0x468 the
    /// dynamic power gating of the PHY.
    Core4c0 [
        CFG_PG_HYSTERESIS OFFSET(0) NUMBITS(8) [],
        CFG_PG_EN OFFSET(8) NUMBITS(1) [],
        IDLENESS_COUNT_EN OFFSET(10) NUMBITS(4) [],
        PG_EXIT_TIMER OFFSET(16) NUMBITS(8) []
    ],
    /// Core 0x4c4, 32 bits.
    Core4c4 [
        F4_0 OFFSET(0) NUMBITS(5) []
    ],
    /// Core 0x460, 32 bits: the clock power management control.
    CpmControl [
        LCLK_DYN_GATE_EN OFFSET(0) NUMBITS(1) [],
        TXCLK_DYN_GATE_EN OFFSET(1) NUMBITS(1) [],
        L1_PWR_GATE_EN OFFSET(2) NUMBITS(1) [],
        L1_1_PWR_GATE_EN OFFSET(3) NUMBITS(1) [],
        L1_2_PWR_GATE_EN OFFSET(4) NUMBITS(1) [],
        TXCLK_LCNT_GATE_EN OFFSET(5) NUMBITS(1) [],
        TXCLK_REGS_GATE_EN OFFSET(6) NUMBITS(1) [],
        TXCLK_PRBS_GATE_EN OFFSET(7) NUMBITS(1) [],
        REFCLK_REGS_GATE_EN OFFSET(8) NUMBITS(1) [],
        LCLK_DYN_GATE_LATENCY OFFSET(9) NUMBITS(2) [],
        TXCLK_REGS_GATE_LATENCY OFFSET(14) NUMBITS(1) [],
        REFCLK_REGS_GATE_LATENCY OFFSET(15) NUMBITS(1) [],
        LCLK_GATE_TXCLK_FREE OFFSET(16) NUMBITS(1) [],
        IGNORE_REGS_IDLE_IN_PG OFFSET(21) NUMBITS(1) [],
        REFCLK_XSTCLK_EN OFFSET(22) NUMBITS(1) [],
        CLKREQB_UNGATE_TXCLK_EN OFFSET(24) NUMBITS(1) [],
        LCLK_GATE_ALLOW_IN_L1 OFFSET(25) NUMBITS(1) [],
        PG_EARLY_WAKE_EN OFFSET(26) NUMBITS(1) [],
        REGS_IDLE_TO_PG_LATENCY OFFSET(30) NUMBITS(2) []
    ],
    /// Core 0x468, 32 bits: CPM_CONTROL_EXT.
    CpmControlExt [
        DELAY_HOLD_TRAINING_EN OFFSET(1) NUMBITS(1) [],
        LCLK_DS_MODE OFFSET(2) NUMBITS(2) [],
        LCLK_DS_EN OFFSET(4) NUMBITS(1) [],
        HOTPLUG_LCLK_GATING_EN OFFSET(8) NUMBITS(1) []
    ],
    /// Root port config 0x88, 32 bits: Link Control 2 (15:0) and Link
    /// Status 2.
    CfgLinkCntl2 [
        TRANSMIT_MARGIN OFFSET(7) NUMBITS(3) []
    ],
    /// Root port config 0x388, 32 bits: DPC status, its bits write 1 to
    /// clear.
    CfgDpcStatus [
        TRIGGER OFFSET(0) NUMBITS(1) []
    ],
    /// SMN 0x1128_0190, 32 bits: NBIO_CLKREQb_MAP_CNTL, the bridge of
    /// each of the clock request lines 0-7.
    ClkreqMapCntl [
        LINE0 OFFSET(0) NUMBITS(4) [],
        LINE1 OFFSET(4) NUMBITS(4) [],
        LINE2 OFFSET(8) NUMBITS(4) [],
        LINE3 OFFSET(12) NUMBITS(4) [],
        LINE4 OFFSET(16) NUMBITS(4) [],
        LINE5 OFFSET(20) NUMBITS(4) [],
        LINE6 OFFSET(24) NUMBITS(4) [],
        LINE7 OFFSET(28) NUMBITS(4) []
    ],
    /// SMN 0x1128_019c, 32 bits: NBIO_CLKREQb_MAP_CNTL2, the bridges of
    /// lines 8-11 and the lines no port uses.
    ClkreqMapCntl2 [
        LINE8 OFFSET(0) NUMBITS(4) [],
        LINE9 OFFSET(4) NUMBITS(4) [],
        LINE10 OFFSET(8) NUMBITS(4) [],
        LINE11 OFFSET(12) NUMBITS(4) [],
        /// Bit per line.
        UNUSED OFFSET(16) NUMBITS(12) []
    ]
];

const CLKREQ_MAP_CNTL: SmnReg<ClkreqMapCntl::Register> = SmnReg::new(0x1128_0190);
const CLKREQ_MAP_CNTL2: SmnReg<ClkreqMapCntl2::Register> = SmnReg::new(0x1128_019c);
/// The bridge fields of lines 0-7 and 8-11.
const CLKREQ_MAP: [Field<u32, ClkreqMapCntl::Register>; 8] = [
    ClkreqMapCntl::LINE0,
    ClkreqMapCntl::LINE1,
    ClkreqMapCntl::LINE2,
    ClkreqMapCntl::LINE3,
    ClkreqMapCntl::LINE4,
    ClkreqMapCntl::LINE5,
    ClkreqMapCntl::LINE6,
    ClkreqMapCntl::LINE7,
];
const CLKREQ_MAP2: [Field<u32, ClkreqMapCntl2::Register>; MAX_PORTS - 8] = [
    ClkreqMapCntl2::LINE8,
    ClkreqMapCntl2::LINE9,
    ClkreqMapCntl2::LINE10,
    ClkreqMapCntl2::LINE11,
];
/// The SMN alias of the FCH's CLK_REQ# registers, a byte per line.
const FCH_CLKREQ: u32 = 0x02d0_1ef0;

/// Port `local` of `wrapper` in [`crate::nbio::pcie`]'s port numbering.
const fn port(wrapper: u8, local: u8) -> usize {
    wrapper as usize * pcie::PCIE_PORTS_PER_CORE + local as usize
}

const fn tx_id(p: usize) -> SmnReg<TX_ID::Register> {
    SmnReg::new(pcie::port_raw(p, ports::port::TX_ID))
}
const fn lc_training_cntl(p: usize) -> SmnReg<LC_TRAIN_CTL::Register> {
    SmnReg::new(pcie::port_raw(p, ports::port::LC_TRAIN_CTL))
}
const fn lc_state0(p: usize) -> SmnReg<LC_STATE0::Register> {
    SmnReg::new(pcie::port_raw(p, ports::port::LC_STATE0))
}
const fn lc_cntl3(p: usize) -> SmnReg<LcCntl3::Register> {
    SmnReg::new(pcie::port_raw(p, 0x2d4))
}
const fn lc_cntl4(p: usize) -> SmnReg<LC_CTL4::Register> {
    SmnReg::new(pcie::port_raw(p, ports::port::LC_CTL4))
}
const fn lc_l1_pm_substate(p: usize) -> SmnReg<LcL1PmSubstate::Register> {
    SmnReg::new(pcie::port_raw(p, 0x318))
}
const fn lc_l1_pm_substate2(p: usize) -> SmnReg<LcL1PmSubstate2::Register> {
    SmnReg::new(pcie::port_raw(p, 0x320))
}
const fn port_378(p: usize) -> SmnReg<Port378::Register> {
    SmnReg::new(pcie::port_raw(p, 0x378))
}
/// Port 0x388, 32 bits: written as a whole.
const fn port_388(p: usize) -> SmnReg {
    SmnReg::new(pcie::port_raw(p, 0x388))
}
const fn lc_eq_cntl_8gt(p: usize) -> SmnReg<LcEqCntl::Register> {
    SmnReg::new(pcie::port_raw(p, 0x390))
}
const fn lc_eq_cntl_16gt(p: usize) -> SmnReg<LcEqCntl::Register> {
    SmnReg::new(pcie::port_raw(p, 0x394))
}
const fn lc_speed_cntl(p: usize) -> SmnReg<LcSpeedCntl::Register> {
    SmnReg::new(pcie::port_raw(p, 0x414))
}
const fn port_600(p: usize) -> SmnReg<Port600::Register> {
    SmnReg::new(pcie::port_raw(p, 0x600))
}
const fn ci_cntl(c: usize) -> SmnReg<CORE_CI_CTL::Register> {
    SmnReg::new(pcie::core_raw(c, ports::core_reg::CI_CTL))
}
const fn core_4c0(c: usize) -> SmnReg<Core4c0::Register> {
    SmnReg::new(pcie::core_raw(c, 0x4c0))
}
const fn core_4c4(c: usize) -> SmnReg<Core4c4::Register> {
    SmnReg::new(pcie::core_raw(c, 0x4c4))
}
const fn cpm_control(c: usize) -> SmnReg<CpmControl::Register> {
    SmnReg::new(pcie::cpm_control(c))
}
const fn cpm_control_ext(c: usize) -> SmnReg<CpmControlExt::Register> {
    SmnReg::new(pcie::core_raw(c, 0x468))
}
const fn pcie_cap(p: usize) -> SmnReg<CFG_PCIE_CAP::Register> {
    SmnReg::new(pcie::config_raw(p, ports::cfg::PCIE_CAP))
}
const fn slot_cap(p: usize) -> SmnReg<CFG_SLOT_CAP::Register> {
    SmnReg::new(pcie::config_raw(p, ports::cfg::SLOT_CAP))
}
const fn link_cntl2(p: usize) -> SmnReg<CfgLinkCntl2::Register> {
    SmnReg::new(pcie::config_raw(p, 0x88))
}
const fn dpc_status(p: usize) -> SmnReg<CfgDpcStatus::Register> {
    SmnReg::new(pcie::config_raw(p, ports::cfg::DPC_STATUS))
}

/// The devfn of every physical bridge ([`super::remap`]) into the IOHC's
/// remap registers: from 0xB8 as the RS IOHC's are, not from the 0xC0 of
/// the ZP and RV IOHCs ([`iohc::nb_prog_device_remap`]).
pub(super) fn remap<P: ConfigRegionAccess>(smn: &Smn<P>, table: &[u8; MAX_PORTS]) {
    for (bridge, &devfn) in table.iter().enumerate() {
        smn.reg(remap_register(bridge))
            .modify(iohc::NbProgDeviceRemap::DEVFN.val(devfn.into()));
    }
}
pub const fn remap_register(bridge: usize) -> SmnReg<iohc::NbProgDeviceRemap::Register> {
    SmnReg::new(0x13b1_00b8 + bridge as u32 * 4)
}

/// The Data Link Feature straps of `b`: the capability on (wrapper), local
/// data on and exchange off (port), for an engine whose Data Link Feature
/// and exchange control are 0. Request 0Ch, after map: `(wrapper, index,
/// value)`.
pub(super) const fn dlf_straps(b: &Binding) -> [(u8, u16, u32); 3] {
    let w = b.engine.wrapper;
    [
        (w, strap::DLF_EN, 1),
        (w, strap::port(strap::DLF_LOCAL, b.local), 1),
        (w, strap::port(strap::DLF_EXCHANGE, b.local), 0),
    ]
}

/// Before configure, on a board port's registers: no EQ bypass, EQ search
/// mode 0 at 8 and 16 GT/s, loopback waits for every active lane, the
/// compliance pass allowed, dynamic lane power state 0, unused lanes on.
pub(super) fn before_configure<P: ConfigRegionAccess>(smn: &Smn<P>, b: &Binding) {
    let p = port(b.engine.wrapper, b.local);
    for eq in [lc_eq_cntl_8gt(p), lc_eq_cntl_16gt(p)] {
        smn.reg(eq).modify(
            LcEqCntl::BYPASS_PHASE3::CLEAR
                + LcEqCntl::DISABLE_PHASE23::CLEAR
                + LcEqCntl::SEARCH_MODE.val(0),
        );
    }
    smn.reg(port_378(p))
        .modify(Port378::LOOPBACK_WAIT_ALL_LANES::SET);
    smn.reg(port_600(p))
        .modify(Port600::ALLOW_COMPLIANCE_PASS::SET);
    smn.reg(pcie::lc_link_width_cntl(p))
        .modify(pcie::LcLinkWidthCntl::LC_DYN_LANES_PWR_STATE.val(0));
    smn.reg(pcie::lc_link_width_cntl(p))
        .modify(pcie::LcLinkWidthCntl::LC_TURN_OFF_UNUSED_LANES::CLEAR);
}

/// After configure: clear a latched DPC trigger on every port of both
/// cores, bit 15 of 0x600 on the board's ports, and have each core ignore
/// completion timeout errors. Returns the ports whose DPC had triggered,
/// as `(wrapper, port)`.
pub(super) fn after_configure<P: ConfigRegionAccess>(
    smn: &Smn<P>,
    bindings: &[Binding],
) -> heapless::Vec<(u8, u8), MAX_PORTS> {
    let mut triggered = heapless::Vec::new();
    for wrapper in 0..WRAPPERS.len() as u8 {
        for local in (0..PORTS_PER_WRAPPER).rev() {
            let dpc = smn.reg(dpc_status(port(wrapper, local)));
            let status = dpc.extract();
            if status.is_set(CfgDpcStatus::TRIGGER) {
                dpc.set(status.get());
                let _ = triggered.push((wrapper, local));
            }
        }
        // Completion timeout errors are ignored.
        smn.reg(ci_cntl(wrapper.into()))
            .modify(CORE_CI_CTL::BIT31::SET);
    }
    for b in bindings {
        let p = port(b.engine.wrapper, b.local);
        smn.reg(port_600(p)).modify(Port600::BIT15::CLEAR);
    }
    triggered
}

/// LC_STATE0-5 of a port: its LTSSM's current and previous states.
pub fn lc_state<P: ConfigRegionAccess>(smn: &Smn<P>, b: &Binding) -> [u32; 6] {
    let p = port(b.engine.wrapper, b.local);
    core::array::from_fn(|i| smn.reg(lc_state0(p).offset(4 * i as u32)).get())
}

/// How many ports of each wrapper get the dynamic PHY power gating after
/// training: the first three of the first wrapper and all six of the
/// second. Whether the first wrapper's other three could take it is not
/// known; they are left as they come out of reset.
const GATED_PORTS: [u8; WRAPPERS.len()] = [3, PORTS_PER_WRAPPER];

/// After training: the cores with a board port, every trained port, the
/// root bridge's bus range (`buses`), ARI, the bridges' interrupt routes
/// and which bridges PCI sees: the trained ports'.
pub fn after_training<P: ConfigRegionAccess>(smn: &Smn<P>, bindings: &[Binding], buses: (u8, u8)) {
    for wrapper in 0..WRAPPERS.len() as u8 {
        if !bindings.iter().any(|b| b.engine.wrapper == wrapper) {
            continue;
        }
        let c = usize::from(wrapper);
        smn.reg(pcie::cntl(c))
            .modify(pcie::Cntl::RX_RCB_INVALID_SIZE_DIS::CLEAR + pcie::Cntl::BIT21::SET);
        // EDB errors not reported.
        smn.reg(pcie::p_cntl(c))
            .modify(pcie::PCntl::P_IGNORE_EDB_ERR::SET + pcie::PCntl::P_ELEC_IDLE_MODE.val(1));
        // The atomic operations, as the controller's straps have them.
        smn.reg(pcie::strap_f0(c))
            .modify(pcie::StrapF0::PCD_D1::SET + pcie::StrapF0::BIT20::SET);
    }
    for b in bindings.iter().filter(|b| b.trained()) {
        port_after_training(smn, b, buses.0);
    }
    program_clkreq_map(smn, bindings);
    smn.reg(iohc::iohc_rb_bus_route(0)).write(
        iohc::IohcRbBusRoute::BASE.val(buses.0.into())
            + iohc::IohcRbBusRoute::LIMIT.val(buses.1.into()),
    );
    smn.reg(iohc::IOHC_FEATURE_CNTL)
        .modify(iohc::IohcFeatureCntl::ARI::SET);
    route_interrupts(smn);
    for bridge in 0..MAX_PORTS as u8 {
        set_visible(smn, bridge, false);
    }
    for b in bindings.iter().filter(|b| b.trained()) {
        set_visible(smn, b.logical, true);
    }
}

/// Whether root port `addr` advertises L1 PM Substates with L1.2 support.
fn port_supports_l12(pci: &PciEcam, addr: PciAddress) -> bool {
    let Some(dev) = pci.device(addr) else {
        return false;
    };
    let Some(cap) = dev
        .find_extended_capability(PCI_EXT_CAP_ID_L1SS)
        .filter(|&cap| {
            cap.checked_add(PCI_L1SS_CAP)
                .is_some_and(|off| off <= 0xffc)
        })
    else {
        return false;
    };
    let value = dev.read32(cap + PCI_L1SS_CAP);
    PCI_L1SS_CAPABILITIES::SUPPORTED.is_set(value)
        && (PCI_L1SS_CAPABILITIES::PCIPM_L1_2.is_set(value)
            || PCI_L1SS_CAPABILITIES::ASPM_L1_2.is_set(value))
}

/// After PCI enumeration and link power configuration: enable dynamic
/// clock and power gating on active PCIe cores, trigger the FCH
/// `T_POWER_ON` copy on trained L1.2 ports, and lock each active core's
/// `HwInit` registers last. Returns whether any port requested FCH
/// `T_POWER_ON` copy (so the caller clears `MISCx40.IGNORE_FCH_COPY`).
pub fn after_resources<P: ConfigRegionAccess>(
    smn: &Smn<P>,
    pci: &PciEcam,
    bus: u8,
    bindings: &[Binding],
) -> bool {
    let mut fch_copy = false;
    for wrapper in 0..WRAPPERS.len() as u8 {
        if !bindings.iter().any(|b| b.engine.wrapper == wrapper) {
            continue;
        }
        let c = usize::from(wrapper);
        // The PHY and clocks are power/clock gated dynamically once PCI
        // enumeration has configured the cores.
        smn.reg(pcie::config_cntl(c))
            .modify(pcie::ConfigCntl::DYN_CLK_LATENCY.val(0xf));
        smn.reg(core_4c0(c)).modify(
            Core4c0::CFG_PG_HYSTERESIS.val(0)
                + Core4c0::CFG_PG_EN::SET
                + Core4c0::IDLENESS_COUNT_EN.val(0)
                + Core4c0::PG_EXIT_TIMER.val(0x0f),
        );
        smn.reg(core_4c4(c)).modify(Core4c4::F4_0.val(4));
        smn.reg(cpm_control(c)).modify(
            CpmControl::LCLK_DYN_GATE_EN::SET
                + CpmControl::TXCLK_DYN_GATE_EN::SET
                + CpmControl::L1_PWR_GATE_EN::SET
                + CpmControl::L1_1_PWR_GATE_EN::SET
                + CpmControl::L1_2_PWR_GATE_EN::SET
                + CpmControl::TXCLK_LCNT_GATE_EN::SET
                + CpmControl::TXCLK_REGS_GATE_EN::SET
                + CpmControl::TXCLK_PRBS_GATE_EN::SET
                + CpmControl::REFCLK_REGS_GATE_EN::SET
                + CpmControl::LCLK_DYN_GATE_LATENCY.val(1)
                + CpmControl::TXCLK_REGS_GATE_LATENCY::SET
                + CpmControl::REFCLK_REGS_GATE_LATENCY::SET
                + CpmControl::LCLK_GATE_TXCLK_FREE::CLEAR
                + CpmControl::IGNORE_REGS_IDLE_IN_PG::SET
                + CpmControl::REFCLK_XSTCLK_EN::SET
                + CpmControl::CLKREQB_UNGATE_TXCLK_EN::SET
                + CpmControl::LCLK_GATE_ALLOW_IN_L1::SET
                + CpmControl::PG_EARLY_WAKE_EN::SET
                + CpmControl::REGS_IDLE_TO_PG_LATENCY.val(2),
        );
        smn.reg(cpm_control_ext(c)).modify(
            CpmControlExt::DELAY_HOLD_TRAINING_EN::SET
                + CpmControlExt::LCLK_DS_MODE.val(3)
                + CpmControlExt::LCLK_DS_EN::SET
                + CpmControlExt::HOTPLUG_LCLK_GATING_EN::SET,
        );
        for local in 0..GATED_PORTS[c] {
            let p = port(wrapper, local);
            smn.reg(port_378(p)).modify(Port378::BIT18::SET);
            smn.reg(lc_l1_pm_substate(p))
                .modify(LcL1PmSubstate::LC_DYN_PHY_PG::SET);
            smn.reg(port_388(p)).set(0);
        }
        for b in bindings
            .iter()
            .filter(|b| b.engine.wrapper == wrapper && b.trained())
        {
            if let ClockRequest::Line {
                line,
                l1_substates: true,
            } = b.engine.port.clock
                && port_supports_l12(
                    pci,
                    PciAddress::new(
                        smn.segment(),
                        bus,
                        b.engine.port.device,
                        b.engine.port.function,
                    ),
                )
            {
                let p = port(b.engine.wrapper, b.local);
                // The port's L1.1/L1.2 handshake is on its line's register in
                // the FCH, with the CLKREQ# filter on and T_POWER_ON copied
                // after link_power has programmed L1SS_CTL2.
                smn.reg(lc_l1_pm_substate2(p))
                    .write(LcL1PmSubstate2::FCH_CLKREQ.val(FCH_CLKREQ + line as u32));
                smn.reg(lc_l1_pm_substate(p)).modify(
                    LcL1PmSubstate::LC_CLKREQ_FILTER_EN::SET
                        + LcL1PmSubstate::LC_TPWRON_FCH_COPY.val(3),
                );
                fch_copy = true;
            }
        }
        smn.reg(pcie::cntl(c))
            .modify(pcie::Cntl::HWINIT_WR_LOCK::SET);
    }
    fch_copy
}

fn port_after_training<P: ConfigRegionAccess>(smn: &Smn<P>, b: &Binding, bus: u8) {
    let p = port(b.engine.wrapper, b.local);
    // The requester ID the port sends with: its devfn on the root bus.
    smn.reg(tx_id(p))
        .modify(TX_ID::BUS.val(bus.into()) + TX_ID::DEVFN.val(b.engine.devfn().into()));
    smn.reg(pcie_cap(p))
        .modify(CFG_PCIE_CAP::SLOT_IMPLEMENTED::SET);
    let slot = CFG_SLOT_CAP::PHYSICAL_SLOT.val(b.engine.slot.into());
    smn.reg(slot_cap(p))
        .modify(match b.engine.port.slot_power_w {
            Some(watts) => {
                slot + CFG_SLOT_CAP::POWER_LIMIT_VALUE.val(watts.into())
                    + CFG_SLOT_CAP::POWER_LIMIT_SCALE.val(0)
            }
            None => slot,
        });
    smn.reg(pcie::device_control2(p))
        .modify(pcie::DeviceControl2::COMPLETION_TIMEOUT.val(6));
    smn.reg(pcie::port_304(p))
        .modify(pcie::Port304::BITS.val(3));
    smn.reg(pcie::lc_cntl(p))
        .modify(pcie::LcCntl::LC_L1_IMMEDIATE_ACK::SET);
    smn.reg(pcie::lc_cntl(p))
        .modify(pcie::LcCntl::LC_PMI_TO_L1_DIS::CLEAR);
    smn.reg(pcie::lc_link_width_cntl(p))
        .modify(pcie::LcLinkWidthCntl::LC_DUAL_END_RECONFIG_EN::SET);
    smn.reg(pcie::lc_cntl2(p))
        .modify(pcie::LcCntl2::LC_ELEC_IDLE_MODE.val(1));
    smn.reg(pcie::lc_cntl2(p))
        .modify(pcie::LcCntl2::BIT17::SET + pcie::LcCntl2::BIT18::SET);
    smn.reg(lc_cntl3(p)).modify(LcCntl3::BIT12::SET);
    smn.reg(lc_training_cntl(p)).modify(LC_TRAIN_CTL::BIT6::SET);
    smn.reg(link_cntl2(p))
        .modify(CfgLinkCntl2::TRANSMIT_MARGIN.val(0));
    // The PHY powers down in L1. Its L1.1 and L1.2 power states stay as
    // MPIO trained them.
    smn.reg(lc_cntl4(p)).modify(LC_CTL4::L1_POWERDOWN::SET);
    smn.reg(lc_cntl3(p)).modify(LcCntl3::BIT14::SET);
    smn.reg(lc_speed_cntl(p))
        .modify(LcSpeedCntl::AUTO_SPEED_CHANGE_EN::CLEAR);
}

/// Route each trained port's clock request line to its physical bridge
/// (`wrapper * 6 + local port`) in the NBIO's crossbar. The two registers
/// hold every line, so they are written only when the board states the
/// line of each of its ports ([`ClockRequest`]).
fn program_clkreq_map<P: ConfigRegionAccess>(smn: &Smn<P>, bindings: &[Binding]) {
    // The bridge of the trained port on each line.
    let mut port_of: [Option<u8>; MAX_PORTS] = [None; MAX_PORTS];
    let mut taken = [false; MAX_PORTS];
    for b in bindings {
        let Some(line) = b.engine.port.clock.line() else {
            return;
        };
        if b.trained()
            && let Some(bridge) = taken.get_mut(usize::from(b.bridge))
        {
            port_of[line as usize] = Some(b.bridge);
            *bridge = true;
        }
    }
    // A line no port uses names the bridge of its own number, unless a
    // port's line has taken that one: then the first bridge no line has,
    // so that no two lines name one bridge.
    let mut bridge_of: [u8; MAX_PORTS] = core::array::from_fn(|line| line as u8);
    for line in 0..MAX_PORTS {
        match port_of[line] {
            Some(bridge) => bridge_of[line] = bridge,
            None if taken[line] => {
                if let Some(free) = taken.iter().position(|taken| !taken) {
                    bridge_of[line] = free as u8;
                    taken[free] = true;
                }
            }
            None => {}
        }
    }
    let unused = (0..MAX_PORTS)
        .filter(|&line| port_of[line].is_none())
        .fold(0u32, |lines, line| lines | 1 << line);
    let (low, high) = bridge_of.split_at(CLKREQ_MAP.len());
    smn.reg(CLKREQ_MAP_CNTL).write(
        CLKREQ_MAP
            .iter()
            .zip(low)
            .fold(FieldValue::<u32, _>::none(), |map, (line, &bridge)| {
                map + line.val(bridge.into())
            }),
    );
    smn.reg(CLKREQ_MAP_CNTL2)
        .write(CLKREQ_MAP2.iter().zip(high).fold(
            ClkreqMapCntl2::UNUSED.val(unused),
            |map, (line, &bridge)| map + line.val(bridge.into()),
        ));
}

/// Logical bridge `logical`'s IOHC bridge control: GPP0's six, then GFX's
/// six 8 KiB further on.
fn bridge_cntl(logical: u8) -> SmnReg<iohc::IohcBridgeCntl::Register> {
    let index = usize::from(logical) + if logical < 6 { 0 } else { 2 };
    iohc::iohc_bridge_cntl(index)
}

/// Show (or hide) logical bridge `logical` in PCI; config requests to a
/// hidden one get CRS.
fn set_visible<P: ConfigRegionAccess>(smn: &Smn<P>, logical: u8, visible: bool) {
    use iohc::IohcBridgeCntl::{BRIDGE_DIS, CFG_DIS, CRS_ENABLE};
    smn.reg(bridge_cntl(logical)).modify(
        CRS_ENABLE::SET + BRIDGE_DIS.val((!visible).into()) + CFG_DIS.val((!visible).into()),
    );
}

const fn route(group: u8, swizzle: u8, map: u8) -> Route {
    Route {
        group,
        swizzle,
        map,
    }
}
/// The devfn of each of the IOHC's 20 bridges (GPP0, GPP1, GPP2/3 with
/// the USB4 bridges, the NBIF bridges) and its route into the NBIO IOAPIC.
const ROUTES: [(u8, Route); 20] = [
    (0x09, route(0, 0, 0)),
    (0x0a, route(1, 0, 0)),
    (0x0b, route(2, 0, 0)),
    (0x0c, route(3, 0, 0)),
    (0x0d, route(4, 0, 0)),
    (0x0e, route(5, 0, 0)),
    (0x11, route(5, 0, 1)),
    (0x12, route(5, 2, 1)),
    (0x13, route(5, 2, 1)),
    (0x14, route(4, 2, 1)),
    (0x15, route(3, 2, 1)),
    (0x16, route(2, 2, 1)),
    (0x19, route(1, 2, 2)),
    (0x1a, route(0, 2, 2)),
    (0x1b, route(0, 1, 2)),
    (0x1c, route(1, 1, 2)),
    (0x21, route(2, 2, 3)),
    (0x41, route(3, 2, 4)),
    (0x42, route(4, 2, 4)),
    (0x43, route(5, 2, 4)),
];
/// Which remap register each bridge's devfn is read from.
const PHYSICAL: [u8; 20] = [
    0, 1, 2, 3, 4, 5, 11, 12, 13, 14, 15, 16, 6, 7, 8, 9, 10, 17, 18, 19,
];

/// The NBIO IOAPIC bridge routing register index programmed by
/// [`route_interrupts`] for the bridge at `devfn`, or `None` if `devfn` is not
/// in Phoenix's bridge table.
pub fn interrupt_route_register(devfn: u8) -> Option<usize> {
    ROUTES.iter().position(|&(d, _)| d == devfn)
}

/// The routes for the IOHC's 20 remap registers `devfns`, as `(register,
/// route)`: the n-th devfn found through [`PHYSICAL`] is paired with the
/// n-th found in order, as the vendor's code pairs them.
fn interrupt_routes(devfns: &[u8; 20]) -> [(u8, Route); 20] {
    let mut registers = heapless::Vec::<u8, 20>::new();
    let mut sources = heapless::Vec::<u8, 20>::new();
    for (index, &physical) in PHYSICAL.iter().enumerate() {
        let remapped = devfns[usize::from(physical)];
        for (logical, &(devfn, _)) in ROUTES.iter().enumerate() {
            if remapped == devfn {
                let _ = registers.push(logical as u8);
            }
            if devfns[index] == devfn {
                let _ = sources.push(logical as u8);
            }
        }
    }
    core::array::from_fn(|i| {
        let register = registers.get(i).copied().unwrap_or(0);
        let source = sources.get(i).copied().unwrap_or(0);
        (register, ROUTES[usize::from(source)].1)
    })
}

/// Route every bridge's interrupt through the NBIO IOAPIC by the devfns
/// the remap registers now hold.
fn route_interrupts<P: ConfigRegionAccess>(smn: &Smn<P>) {
    let devfns = core::array::from_fn(|i| {
        smn.reg(remap_register(i))
            .read(iohc::NbProgDeviceRemap::DEVFN) as u8
    });
    for (register, route) in interrupt_routes(&devfns) {
        smn.reg(br_interrupt_routing(usize::from(register))).write(
            BridgeRouting::GROUP.val(route.group.into())
                + BridgeRouting::SWIZZLE.val(route.swizzle.into())
                + BridgeRouting::MAP.val(route.map.into()),
        );
    }
}

/// The USB4 controllers' PCIe tunnel bridges, 3.1 and 4.1, which become
/// hot-plug slots after training ([`usb4_hotplug`]).
pub const USB4_BRIDGES: [u8; 2] = [fstart_pci::devfn(3, 1), fstart_pci::devfn(4, 1)];
/// LC_STATE0 of the port behind each of them: where the tunnel's link
/// state reads.
pub const USB4_LC_STATE0: [SmnReg<LC_STATE0::Register>; 2] = [
    SmnReg::new(0x1134_0000 + ports::port::LC_STATE0),
    SmnReg::new(0x1144_0000 + ports::port::LC_STATE0),
];

/// Make the USB4 tunnel bridge `bridge` a hot-plug slot: surprise hot-plug
/// in a slot that is implemented, with its hot-plug, link state and
/// presence interrupts on.
pub fn usb4_hotplug<P: ConfigRegionAccess>(pci: &P, bridge: PciAddress) {
    // SAFETY: dword registers of the root port's PCI Express capability,
    // which the BSP owns before the bus is enumerated.
    let (slot_cap, slot_ctl, pcie_cap) = unsafe {
        (
            ConfigRegister::<_, CFG_SLOT_CAP::Register>::new(
                pci,
                bridge,
                ports::cfg::SLOT_CAP as u16,
            ),
            ConfigRegister::<_, CFG_SLOT_CTL::Register>::new(
                pci,
                bridge,
                ports::cfg::SLOT_CTL as u16,
            ),
            ConfigRegister::<_, CFG_PCIE_CAP::Register>::new(
                pci,
                bridge,
                ports::cfg::PCIE_CAP as u16,
            ),
        )
    };
    slot_cap.modify(CFG_SLOT_CAP::HOTPLUG_SURPRISE::SET + CFG_SLOT_CAP::HOTPLUG_CAPABLE::SET);
    pcie_cap.modify(CFG_PCIE_CAP::SLOT_IMPLEMENTED::SET);
    // One write of slot control. Slot Status is the upper half of this
    // dword: the events latched before now are cleared with it (write 1
    // clears), so the first one the OS sees is one that happens after it
    // took the port.
    slot_ctl.modify(
        CFG_SLOT_CTL::HOTPLUG_INTERRUPT_EN::SET
            + CFG_SLOT_CTL::DLL_STATE_CHANGE_EN::SET
            + CFG_SLOT_CTL::PRESENCE_CHANGE_EN::SET
            + CFG_SLOT_CTL::STATUS_CHANGES.val(0x1f)
            + CFG_SLOT_CTL::DLL_STATE_CHANGED::SET,
    );
}

const _: () = assert!(NATIVE_DEVFNS.len() == MAX_PORTS);
