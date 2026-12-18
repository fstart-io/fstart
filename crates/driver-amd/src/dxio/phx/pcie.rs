// SPDX-License-Identifier: MIT OR Apache-2.0
//! The PCIe core and port registers openSIL `MpioCfgPointsPhx.c` programs
//! around MPIO's phases on Phoenix, with its input blocks as coreboot ran
//! them on unit 516 ([`super::Policy::OPENSIL`] and the engine defaults of
//! `PcieEngineConfigDefaults`):
//!
//! - [`remap`]: the bridges' devfns, after map (`PcieSetPortPciAddressMap`);
//! - [`before_configure`]: per board port, EQ, loopback, compliance pass
//!   and lane power (`MpioCfgBeforeReconfigEventPhx`), and its Data Link
//!   Feature straps ([`dlf_straps`]);
//! - [`after_configure`]: DPC status, the per-port bit 15 of 0x600, CTO
//!   errors ignored (`MpioCfgWrapperAfterBifurcationPhx`);
//! - [`after_training`]: the cores and trained ports
//!   (`PcieCommonCoreConfigurationPhx`, `PcieCommonEngineConfigurationPhx`),
//!   the root bridge's bus range and ARI (`InitBusRangesAndAriPhx`), the
//!   bridges' interrupt routes (`IoapicRoutingProcess`) and visibility
//!   (`MpioVisibilityControl`).
//!
//! The registers are named by their SMN offsets as openSIL names them
//! (`NBIOBASEREGx1114xxxx` port, `x1118xxxx` core, `PCIERCCFGx1110xxxx`
//! root-port config); the field names are its comments'.
use super::{Binding, MAX_PORTS, NATIVE_DEVFNS, PORTS_PER_WRAPPER, Policy, WRAPPERS, strap};
use crate::nbio::{iohc, pcie};
use crate::smn::{Smn, SmnReg};
use fstart_pci::ConfigRegionAccess;
use tock_registers::interfaces::{ReadWriteable, Writeable};

/// Port `local` of `wrapper` in [`crate::nbio::pcie`]'s port numbering.
const fn port(wrapper: u8, local: u8) -> usize {
    wrapper as usize * pcie::PCIE_PORTS_PER_CORE + local as usize
}
/// The root port's config space alias in SMN.
const fn rc(wrapper: u8, local: u8, offset: u32) -> u32 {
    0x1110_0000 + (wrapper as u32) * 0x10_0000 + (local as u32) * 0x1000 + offset
}

/// Port registers.
const EQ_8GT: u32 = 0x390;
const EQ_16GT: u32 = 0x394;
const EQ_BYPASS_PHASE3: u32 = 1 << 9;
const EQ_DISABLE_PHASE23: u32 = 1 << 6;
const EQ_SEARCH_MODE: u32 = 3 << 2;
const LOOPBACK: u32 = 0x378;
const LOOPBACK_WAIT_ALL_LANES: u32 = 1 << 1;
const PORT_600: u32 = 0x600;
const ALLOW_COMPLIANCE_PASS: u32 = 1 << 20;
const PORT_600_BIT15: u32 = 1 << 15;
const TURN_OFF_UNUSED_LANES: u32 = 1 << 30;
const LC_STATE: u32 = 0x294;
const LC_TRAINING_CNTL: u32 = 0x284;
const LC_CNTL3: u32 = 0x2d4;
const LC_CNTL4: u32 = 0x2d8;
const LC_L1_POWERDOWN: u32 = 1 << 4;
const LC_L1SS_POWERDOWN: u32 = 0x318;
const LC_SPEED_CNTL: u32 = 0x414;
/// Root-port config registers.
const PCIE_CAP: u32 = 0x058;
const SLOT_IMPLEMENTED: u32 = 1 << (8 + 16);
const SLOT_CAP: u32 = 0x06c;
const LINK_CNTL2: u32 = 0x088;
const TX_MARGIN: u32 = 7 << 7;
const DPC_STATUS: u32 = 0x388;
/// Core registers.
const CORE_TX_CNTL: u32 = 0x080;
const CTO_IGNORE_ERROR: u32 = 1 << 31;

/// The engine defaults openSIL leaves the lotus ports at
/// (`PcieEngineConfigDefaults`): 75 W slot power, scale 0.
const SLOT_POWER: u32 = 75;

/// The devfn of every physical bridge ([`super::remap`]) into the IOHC's
/// remap registers (openSIL `IOHCx13b100b8`). Phoenix's are at 0xB8, not
/// the RS IOHC's 0xC0.
pub fn remap<P: ConfigRegionAccess>(smn: &Smn<P>, table: &[u8; MAX_PORTS]) {
    for (bridge, &devfn) in table.iter().enumerate() {
        smn.reg(remap_register(bridge))
            .modify(iohc::NbProgDeviceRemap::DEVFN.val(devfn.into()));
    }
}
const fn remap_register(bridge: usize) -> SmnReg<iohc::NbProgDeviceRemap::Register> {
    SmnReg::new(0x13b1_00b8 + bridge as u32 * 4)
}

/// The Data Link Feature straps of `b`: the capability on (wrapper), local
/// data on and exchange off (port), as openSIL writes them for an engine
/// whose `DataLinkFeature` and exchange control are 0. Request 0Ch, after
/// map: `(wrapper, index, value)`.
pub const fn dlf_straps(b: &Binding) -> [(u8, u16, u32); 3] {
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
pub fn before_configure<P: ConfigRegionAccess>(smn: &Smn<P>, b: &Binding) {
    let p = port(b.engine.wrapper, b.local);
    for eq in [EQ_8GT, EQ_16GT] {
        smn.modify32(
            pcie::port_raw(p, eq),
            EQ_BYPASS_PHASE3 | EQ_DISABLE_PHASE23 | EQ_SEARCH_MODE,
            0,
        );
    }
    smn.modify32(pcie::port_raw(p, LOOPBACK), 0, LOOPBACK_WAIT_ALL_LANES);
    smn.modify32(pcie::port_raw(p, PORT_600), 0, ALLOW_COMPLIANCE_PASS);
    smn.reg(pcie::lc_link_width_cntl(p))
        .modify(pcie::LcLinkWidthCntl::LC_DYN_LANES_PWR_STATE.val(0));
    smn.modify32(pcie::port_raw(p, 0x288), TURN_OFF_UNUSED_LANES, 0);
}

/// After configure: clear a latched DPC trigger on every port of both
/// cores, bit 15 of 0x600 on the board's ports, and have each core ignore
/// completion timeout errors (`CfgNbioCTOIgnoreError`). Returns the ports
/// whose DPC had triggered, as `wrapper << 4 | port`.
pub fn after_configure<P: ConfigRegionAccess>(
    smn: &Smn<P>,
    bindings: &[Binding],
) -> heapless::Vec<u8, MAX_PORTS> {
    let mut triggered = heapless::Vec::new();
    for wrapper in 0..WRAPPERS.len() as u8 {
        for local in (0..PORTS_PER_WRAPPER).rev() {
            let status = smn.read32(rc(wrapper, local, DPC_STATUS));
            if status & 1 != 0 {
                smn.write32(rc(wrapper, local, DPC_STATUS), status);
                let _ = triggered.push(wrapper << 4 | local);
            }
        }
        smn.modify32(
            pcie::core_raw(wrapper.into(), CORE_TX_CNTL),
            0,
            CTO_IGNORE_ERROR,
        );
    }
    for b in bindings {
        let p = port(b.engine.wrapper, b.local);
        smn.modify32(pcie::port_raw(p, PORT_600), PORT_600_BIT15, 0);
    }
    triggered
}

/// LC_STATE0-5 of a port: its LTSSM's current and previous states.
pub fn lc_state<P: ConfigRegionAccess>(smn: &Smn<P>, b: &Binding) -> [u32; 6] {
    let p = port(b.engine.wrapper, b.local);
    core::array::from_fn(|i| smn.read32(pcie::port_raw(p, LC_STATE + 4 * i as u32)))
}

/// After training: the cores with a board port, every trained port, the
/// root bridge's bus range (`buses`), ARI, the bridges' interrupt routes
/// and which bridges PCI sees: the trained ports'.
pub fn after_training<P: ConfigRegionAccess>(
    smn: &Smn<P>,
    bindings: &[Binding],
    policy: &Policy,
    buses: (u8, u8),
) {
    for wrapper in 0..WRAPPERS.len() as u8 {
        if !bindings.iter().any(|b| b.engine.wrapper == wrapper) {
            continue;
        }
        let c = usize::from(wrapper);
        smn.modify32(pcie::core_raw(c, 0x040), 1 << 17, 1 << 21);
        // EDB errors not reported (`AmdNbioReportEdbErrors` off).
        smn.reg(pcie::p_cntl(c))
            .modify(pcie::PCntl::P_IGNORE_EDB_ERR::SET + pcie::PCntl::P_ELEC_IDLE_MODE.val(1));
        let atomics = u32::from(policy.atomics);
        smn.modify32(
            pcie::core_raw(c, 0x2c0),
            1 << 18 | 1 << 20,
            atomics << 18 | atomics << 20,
        );
    }
    for b in bindings.iter().filter(|b| b.trained()) {
        port_after_training(smn, b, buses.0);
    }
    smn.reg(iohc::iohc_rb_bus_route(0)).write(
        iohc::IohcRbBusRoute::BASE.val(buses.0.into())
            + iohc::IohcRbBusRoute::LIMIT.val(buses.1.into()),
    );
    if policy.ari {
        smn.reg(iohc::IOHC_FEATURE_CNTL)
            .modify(iohc::IohcFeatureCntl::ARI::SET);
    }
    route_interrupts(smn);
    for bridge in 0..MAX_PORTS as u8 {
        set_visible(smn, bridge, false);
    }
    for b in bindings.iter().filter(|b| b.trained()) {
        set_visible(smn, b.logical, true);
    }
}

fn port_after_training<P: ConfigRegionAccess>(smn: &Smn<P>, b: &Binding, bus: u8) {
    let (w, l) = (b.engine.wrapper, b.local);
    let p = port(w, l);
    // The requester ID the port sends with: its devfn on the root bus.
    smn.modify32(
        pcie::port_raw(p, 0x084),
        0xffff,
        u32::from(bus) << 8 | u32::from(b.engine.devfn()),
    );
    smn.modify32(rc(w, l, PCIE_CAP), 0, SLOT_IMPLEMENTED);
    smn.modify32(
        rc(w, l, SLOT_CAP),
        0xfff8_0000 | 0x7f80 | 0x1_8000,
        u32::from(b.engine.slot) << 19 | SLOT_POWER << 7,
    );
    smn.reg(pcie::device_control2(p))
        .modify(pcie::DeviceControl2::COMPLETION_TIMEOUT.val(6));
    smn.reg(pcie::port_304(p))
        .modify(pcie::Port304::BITS.val(3));
    smn.reg(pcie::lc_cntl(p))
        .modify(pcie::LcCntl::LC_L1_IMMEDIATE_ACK::SET);
    smn.modify32(pcie::port_raw(p, 0x280), 1 << 16, 0);
    smn.reg(pcie::lc_link_width_cntl(p))
        .modify(pcie::LcLinkWidthCntl::LC_DUAL_END_RECONFIG_EN::SET);
    smn.reg(pcie::lc_cntl2(p))
        .modify(pcie::LcCntl2::LC_ELEC_IDLE_MODE.val(1));
    smn.modify32(pcie::port_raw(p, 0x2c4), 0, 1 << 17 | 1 << 18);
    smn.modify32(pcie::port_raw(p, LC_CNTL3), 0, 1 << 12);
    smn.modify32(pcie::port_raw(p, LC_TRAINING_CNTL), 0, 1 << 6);
    smn.modify32(rc(w, l, LINK_CNTL2), TX_MARGIN, 0);
    smn.modify32(pcie::port_raw(p, LC_CNTL4), LC_L1_POWERDOWN, 0);
    smn.modify32(pcie::port_raw(p, LC_L1SS_POWERDOWN), 7 << 16 | 7 << 20, 0);
    smn.modify32(pcie::port_raw(p, LC_CNTL3), 0, 1 << 14);
    smn.modify32(pcie::port_raw(p, LC_SPEED_CNTL), 1 << 12, 0);
}

/// Logical bridge `logical`'s IOHC bridge control: GPP0's six, then GFX's
/// six 8 KiB further on.
fn bridge_cntl(logical: u8) -> SmnReg<iohc::IohcBridgeCntl::Register> {
    let index = usize::from(logical) + if logical < 6 { 0 } else { 2 };
    iohc::iohc_bridge_cntl(index)
}

/// Show (or hide) logical bridge `logical` in PCI; config requests to a
/// hidden one get CRS.
pub fn set_visible<P: ConfigRegionAccess>(smn: &Smn<P>, logical: u8, visible: bool) {
    use iohc::IohcBridgeCntl::{BRIDGE_DIS, CFG_DIS, CRS_ENABLE};
    smn.reg(bridge_cntl(logical)).modify(
        CRS_ENABLE::SET + BRIDGE_DIS.val((!visible).into()) + CFG_DIS.val((!visible).into()),
    );
}

/// The devfn of each of the IOHC's 20 bridges (GPP0, GPP1, GPP2/3 with
/// the USB4 bridges, the NBIF bridges) and its NBIO IOAPIC route (openSIL
/// `IoapicRoutingProcess`'s map).
const ROUTES: [(u8, u32); 20] = [
    (0x09, 0),
    (0x0a, 1),
    (0x0b, 2),
    (0x0c, 3),
    (0x0d, 4),
    (0x0e, 5),
    (0x11, 0x10005),
    (0x12, 0x10025),
    (0x13, 0x10025),
    (0x14, 0x10024),
    (0x15, 0x10023),
    (0x16, 0x10022),
    (0x19, 0x20021),
    (0x1a, 0x20020),
    (0x1b, 0x20010),
    (0x1c, 0x20011),
    (0x21, 0x30022),
    (0x41, 0x40023),
    (0x42, 0x40024),
    (0x43, 0x40025),
];
/// Which remap register each bridge's devfn is read from (openSIL
/// `PhysicalBridgeIdRemapList`).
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
/// value)`: openSIL's algorithm, which pairs the n-th devfn found through
/// [`PHYSICAL`] with the n-th found in order.
pub fn interrupt_routes(devfns: &[u8; 20]) -> [(u8, u32); 20] {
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
pub fn route_interrupts<P: ConfigRegionAccess>(smn: &Smn<P>) {
    let devfns: [u8; 20] = core::array::from_fn(|i| smn.read32(0x13b1_00b8 + 4 * i as u32) as u8);
    use tock_registers::interfaces::Writeable;
    for (register, value) in interrupt_routes(&devfns) {
        smn.reg(crate::nbio::ioapic::br_interrupt_routing(usize::from(
            register,
        )))
        .set(value);
    }
}

/// The USB4 controllers' PCIe tunnel bridges, 3.1 and 4.1, which openSIL
/// makes hotplug slots after training (`MpioHotplugConfigureUSB4Phx`).
pub const USB4_BRIDGES: [u8; 2] = [3 << 3 | 1, 4 << 3 | 1];
/// Its config-space bits, set in order: `(offset, bits)`.
pub const USB4_HOTPLUG: [(u16, u32); 5] = [
    // Slot capabilities: hot-plug surprise, hot-plug capable.
    (0x6c, 1 << 5 | 1 << 6),
    // Slot control: hot-plug interrupt enable.
    (0x70, 1 << 5),
    // PCIe capabilities (0x5a, upper half of 0x58): slot implemented.
    (0x58, 1 << (8 + 16)),
    // Slot control: DLL state changed and presence detect changed enables.
    (0x70, 1 << 12),
    (0x70, 1 << 3),
];

const _: () = assert!(NATIVE_DEVFNS.len() == MAX_PORTS);
