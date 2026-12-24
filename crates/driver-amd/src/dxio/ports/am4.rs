//! The AM4 DXE PCIe callback (AmdNbioPcieDxe
//! e1db609a-d413-4791-c6ee-093d8bc047a4). These are the NBIO-specific
//! steps around fstart_pci's generic post-enumeration PCIe configuration.

use fstart_core::services::Timer;
use fstart_pci::{ConfigRegionAccess, ConfigRegister, PciAddress, PciEcam};
use heapless::Vec;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};
use tock_registers::register_bitfields;

use super::{
    AM4_LC_CTL_290, CFG_LINK_CTL2, CFG_PCIE_CAP, CFG_SLOT_CAP, CORE_P_CTL, CORE_SDP_CTL, LC_CTL,
    LC_CTL2, LC_CTL3, LC_CTL4, LC_CTL6, LC_CTL8, LC_CTL11, LC_TRAIN_CTL, LC_WIDTH_CTL, MappedPort,
    PERST_PINS, PORT_HW_DBG, PcieCore, assign_ports, cfg, clear_tx_flush_disable, core_reg,
    eq_presets, hide_bridges, map_ports, port, post_training_core_ssp, set_rx_margin_and_ci,
    set_trained_link_timing, set_tx_requester, show_bridge, strap,
};
use crate::dxio::lanes::{Engine, EqPresets, PcieEngine, Speed};
use crate::dxio::{
    self, ClockRequest, DxioError, DxioPolicy, Hooks, PcieReset, ResetState, Unit, UnitView,
};
use crate::fch::gpio::{self, Pin};
use crate::nbio::{Nbio, NbioPolicy, pcie, ssp::am4 as nbio_am4};
use crate::smu::{SmuMessages, v11::desktop::lane_map::MtsLaneMap};
use crate::window::Window;

/// AmdNbioPciePei 21be6180-733a-443b-df46-41c008047687, VAs
/// 0x09e46bcf..0x09e4745d. The firmware programs these before reconfiguration.
pub(super) fn before_reconfig<P: ConfigRegionAccess + Clone>(
    c: &PcieCore<'_, P>,
    port: u8,
    pcie: &PcieEngine,
) {
    eq_presets(c, pcie.eq.unwrap_or(EqPresets::DONOR));
    let gen3 = c.port_reg::<LC_CTL4::Register>(port, port::LC_CTL4);
    let gen4 = c.port_reg::<LC_CTL8::Register>(port, port::LC_CTL8);
    gen3.modify(LC_CTL4::BIT16::CLEAR);
    gen4.modify(LC_CTL8::BIT11::CLEAR);
    gen3.modify(LC_CTL4::BIT11::CLEAR);
    gen4.modify(LC_CTL8::BIT8::CLEAR);
    gen3.modify(
        LC_CTL4::EQ_8GT_MODE.val(u32::from(crate::dxio::ssp::am4::eq_mode(pcie).unwrap_or(0))),
    );
    gen4.modify(LC_CTL8::EQ_16GT_MODE.val(0));
    c.port_reg::<LC_CTL11::Register>(port, port::LC_CTL11)
        .modify(LC_CTL11::BIT13::SET);
    c.write_strap(strap::port(strap::P_EXT_FMT_SUP, port), 1);
    c.write_strap(strap::port(strap::P_E2E_TLP_PREFIX_EN, port), 1);
    c.write_strap(0x5A, 1);
    c.write_strap(strap::port(strap::P_SPC_MODE_8GT, port), 1);
}

pub(super) fn before_reconfig_core<P: ConfigRegionAccess + Clone>(c: &PcieCore<'_, P>) {
    // 0x09e476a0: after the wrapper's port walk, selector 75h takes wrapper + 2.
    c.write_strap(0x75, u32::from(c.core) + 2);
    for (selector, value) in [
        (strap::GEN3_DIS, 0),
        (strap::GEN4_DIS, 0),
        (strap::CPL_ABORT_ERR_EN, 0),
        (strap::AER_EN, 1),
        (strap::ECRC_GEN_EN, 1),
        (strap::ECRC_CHECK_EN, 1),
    ] {
        c.write_strap(selector, value);
    }
    for selector in (0x6E..=0x74).chain(0xAF..=0xB8) {
        c.write_strap(selector, 1);
    }
    c.write_strap(strap::TPH_EN, 1);
    c.write_strap(strap::LTR_SUP, 1);
    c.write_strap(0x17, 0);
}

fn exposed(p: &MappedPort, config: &PcieEngine) -> bool {
    p.trained || config.hotplug.is_some_and(|h| h.kind.keeps_bridge())
}

/// The link-ready visitor in AmdNbioPciePei 0x09e48acd. It runs when
/// InitStatus is 8 or hotplug exposes a port even without a trained link.
fn finish_exposed_port<P: ConfigRegionAccess + Clone>(
    c: &PcieCore<'_, P>,
    p: &MappedPort,
    config: &PcieEngine,
) {
    let port = p.port;
    set_tx_requester(c, p);
    c.cfg_reg::<CFG_PCIE_CAP::Register>(port, cfg::PCIE_CAP)
        .modify(CFG_PCIE_CAP::SLOT_IMPLEMENTED::SET);
    c.cfg_reg::<CFG_SLOT_CAP::Register>(port, cfg::SLOT_CAP)
        .modify(CFG_SLOT_CAP::PHYSICAL_SLOT.val(config.slot.unwrap_or(0).into()));
    set_trained_link_timing(c, port);
    c.port_reg::<LC_WIDTH_CTL::Register>(port, port::LC_WIDTH_CTL)
        .modify(LC_WIDTH_CTL::BIT19::SET + LC_WIDTH_CTL::BIT10::SET);
    c.port_reg::<LC_CTL2::Register>(port, port::LC_CTL2)
        .modify(LC_CTL2::F15_14.val(1));
    c.port_reg::<LC_CTL3::Register>(port, 0x2d4)
        .modify(LC_CTL3::BIT12::SET);
    c.port_reg::<LC_TRAIN_CTL::Register>(port, port::LC_TRAIN_CTL)
        .modify(LC_TRAIN_CTL::BIT6::SET);
    c.port_reg::<PORT_HW_DBG::Register>(port, port::HW_DBG)
        .modify(PORT_HW_DBG::BIT15::SET);
    // MSI 0x09e48e38..7f: program Tx Margin from the topology template.
    // No margin override in the cold-boot template; preserve speed and other fields.
    c.cfg_reg::<CFG_LINK_CTL2::Register>(port, 0x88)
        .modify(CFG_LINK_CTL2::TRANSMIT_MARGIN.val(0));
    // MSI 0x09e49102..27: Port strap eah on the default L1SS-off path.
    c.write_strap(strap::port(0xea, port), 7);
}

/// The platform's DXE knobs for one root port that DXIO configured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortPolicy {
    /// Limit in watts (0.1/0.01/0.001 W scales are not used by AM4).
    pub slot_power_w: Option<u8>,
    /// Board signal; the AM4 SST maps five CLKREQ# inputs.
    pub clock_request: ClockRequest,
    /// Whether this link uses L1 PM substates. CLKREQ# is mapped only if the
    /// port trained and this is enabled; the board also configures the FCH.
    pub l1_substates: bool,
    pub aer: AerPolicy,
}

impl Default for PortPolicy {
    fn default() -> Self {
        Self {
            slot_power_w: None,
            clock_request: ClockRequest::Disabled,
            l1_substates: false,
            aer: AerPolicy::default(),
        }
    }
}

/// AER mask/severity fields that the AMD policy table is allowed to change.
/// Zeroes are the unmasked, nonfatal table defaults.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AerPolicy {
    pub correctable_mask: u32,
    pub uncorrectable_mask: u32,
    pub uncorrectable_severity: u32,
}

fn clear_iohc_ras_status(nbio: &Nbio<impl ConfigRegionAccess + Clone>) {
    // MSI RVAs 0x0ca7..0x0d8d: W1C. Do not write a latched status as
    // configuration or clear the unrelated bit 8 in the last register.
    for (offset, mask) in [
        (0x13b2_0800, !0),
        (0x13b2_0dc0, !0),
        (0x13b2_0dc4, !(1 << 8)),
    ] {
        let reg = nbio.reg_at::<()>(nbio.at(offset));
        reg.set(reg.get() & mask);
    }
}

fn clock_gating<P: ConfigRegionAccess + Clone>(core: &PcieCore<'_, P>) {
    // MSI RVAs 0x0756..0x0809. The AM4 wrapper template sets both
    // clock-gating feature bits; these masks leave unrelated live bits.
    const CPM_CONTROL: u32 = 0x460;
    core.nbio
        .modify32(core.core_addr(CPM_CONTROL), 0x0001_9400, 0x0300_4ae3);
    core.nbio.modify32(core.core_addr(0x044), 0, 0xf);
    core.nbio
        .modify32(core.core_addr(core_reg::SDP_CTL), 0, 0x4060);
}

fn aer<P: ConfigRegionAccess + Clone>(core: &PcieCore<'_, P>, port: u8, policy: AerPolicy) {
    // MSI RVAs 0x1d6b..0x2003. The extended config aliases are fixed in
    // this PCIe IP, even when the OS discovers capabilities via the list.
    core.nbio.modify32(core.port_addr(port, 0x1a8), 0, 1);
    for (offset, mask, value) in [
        (0x164, 0x0000_31c0, policy.correctable_mask),
        (0x158, 0x003d_d010, policy.uncorrectable_mask),
        (0x15c, 0x003d_d010, policy.uncorrectable_severity),
    ] {
        core.nbio
            .modify32(core.cfg_addr(port, offset), mask, value & mask);
    }
}

fn slot_power<P: ConfigRegionAccess + Clone>(core: &PcieCore<'_, P>, port: u8, watts: u8) {
    if watts == 0
        || !core
            .cfg_reg::<super::CFG_PCIE_CAP::Register>(port, cfg::PCIE_CAP)
            .is_set(super::CFG_PCIE_CAP::SLOT_IMPLEMENTED)
    {
        return;
    }
    core.cfg_reg::<CFG_SLOT_CAP::Register>(port, cfg::SLOT_CAP)
        .modify(
            CFG_SLOT_CAP::POWER_LIMIT_VALUE.val(u32::from(watts))
                + CFG_SLOT_CAP::POWER_LIMIT_SCALE.val(0),
        );
}

/// The programmed CLKREQ# lines. The platform uses this to enable the same
/// lines on the FCH, after configuring their pads for native use.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ClockRequests {
    pub enabled: [bool; 5],
}

impl ClockRequests {
    /// Enable only the mapped FCH signals, leaving the platform's other
    /// clock outputs alone. Call with the FCH's ACPI-MMIO window after its
    /// pads have been set to the board's native pin functions.
    pub fn enable_on_fch(self, acpi: &impl crate::window::Window) {
        use crate::fch::acpimmio::{GppClkCntrl, MISC_GPP_CLK_CNTRL};
        let reg = acpi.at(MISC_GPP_CLK_CNTRL);
        for (enabled, line) in self.enabled.into_iter().zip([
            GppClkCntrl::CLK0::ClkReq,
            GppClkCntrl::CLK1::ClkReq,
            GppClkCntrl::CLK2::ClkReq,
            GppClkCntrl::CLK3::ClkReq,
            GppClkCntrl::CLK4::ClkReq,
        ]) {
            if enabled {
                reg.modify(line);
            }
        }
    }
}

/// One CLKREQ# input names a physical port of one wrapper. Unassigned
/// lines keep the vendor's 1:1 map to GPP ports and don't gate the clocks.
struct ClockMap([Option<(u8, u8)>; 5]);

impl ClockMap {
    fn add(&mut self, port: &MappedPort, policy: PortPolicy) {
        use ClockRequest::*;
        let pin = match policy.clock_request {
            Pin0 => 0,
            Pin1 => 1,
            Pin2 => 2,
            Pin3 => 3,
            Pin4 => 4,
            _ => return,
        };
        if policy.l1_substates && port.trained {
            self.0[pin] = Some((port.core, port.port));
        }
    }

    fn write(&self, n: &Nbio<impl ConfigRegionAccess + Clone>) -> ClockRequests {
        // MSI RVA 0x64e1 (SST and wrapper CLKREQb_MAP_CNTL), with the table
        // at 0xcec0. Bit 28 keeps the clock running unless a line controls it.
        const ALWAYS_ON: u32 = 1 << 28;
        let mut maps = [ALWAYS_ON; 2];
        let mut sst0 = ALWAYS_ON;
        let mut active = [false; 2];
        for (i, request) in self.0.iter().enumerate() {
            let (core, port) = request.unwrap_or((0, i as u8));
            maps[usize::from(core)] |= u32::from(port) << (i * 4);
            let selector = if request.is_some() {
                active[usize::from(core)] = true;
                0x30 + core * 8 + port
            } else {
                i as u8
            };
            if i < 4 {
                sst0 |= u32::from(selector) << (i * 7);
            }
        }
        for (core, (map, active)) in maps.into_iter().zip(active).enumerate() {
            let core = PcieCore::new(n, core as u8);
            if active {
                // AmdNbioPcieDxe RVAs 0x6669 and 0x66ba: bit 28 on
                // the seven CLKREQ-controlled ports of this wrapper.
                for port in 0..7 {
                    core.port_reg::<LC_CTL::Register>(port, port::LC_CTL)
                        .modify(LC_CTL::BIT28::SET);
                }
            }
            n.write32(
                core.core_addr(0x190),
                if active { map & !ALWAYS_ON } else { map },
            );
        }
        if active[0] || active[1] {
            sst0 &= !ALWAYS_ON;
        }
        let sst0_tail = self.0[4].map_or(4, |(core, port)| 0x30 + core * 8 + port);
        for (address, value) in [
            (0x1780_4000, ALWAYS_ON),
            (0x1780_4004, 0),
            (0x1740_4000, sst0),
            (0x1740_4004, u32::from(sst0_tail)),
        ] {
            n.write32(address, value);
        }
        ClockRequests {
            enabled: self.0.map(|request| request.is_some()),
        }
    }
}

register_bitfields![u32,
    /// ACS capability/control dword at root-port config 0x2a4, 32 bits.
    ACS_CONFIG [
        SOURCE_VALIDATION_ENABLE OFFSET(16) NUMBITS(1) []
    ]
];

fn finish_root_config<P: ConfigRegionAccess + Clone>(n: &Nbio<P>, p: &MappedPort) {
    let address = fstart_pci::address(0, n.bus(), p.devfn);
    // SAFETY: this is a mapped, active root port. The PEI caller owns the
    // port's config until it completes the DXE PCIe pass.
    unsafe {
        let errors = ConfigRegister::<_, ()>::new(n.pci_ref(), address, 0x398);
        let acs = ConfigRegister::<_, ACS_CONFIG::Register>::new(n.pci_ref(), address, 0x2a4);
        // MSI RVAs 0x3c4c and 0x3d07. These root-port settings follow
        // the core locks, independently of the IOHC's SMM error routing.
        errors.set(0x0007_0707);
        // Do not undo isolation already enabled by the generic PCIe pass.
        acs.modify(ACS_CONFIG::SOURCE_VALIDATION_ENABLE::SET);
    }
}

/// The L1 exit latency override table at RVA 0x10720. All entries use
/// encoding 5, and all have PCI vendor ID 0x1022.
const CHIPSET_L1_EXIT_LATENCY: &[u16] = &[
    0x57ad, 0x43c6, 0x43c7, 0x43c8, 0x43d0, 0x43d1, 0x43d2, 0x43d3, 0x43d4, 0x43d5, 0x43d6, 0x43d7,
    0x43d8, 0x43d9, 0x43da, 0x43db, 0x43dc, 0x43dd, 0x43de, 0x43df, 0x43ec, 0x43ee, 0x43ef, 0x43ed,
];

/// A chipset-facing root port and its index in unit 0's engine heap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EarlyLink {
    pub bridge: PciAddress,
    pub engine: u8,
    /// Board-selected restore speed after the temporary Gen1 drop.
    pub speed: Speed,
}

impl EarlyLink {
    /// Program the GPIO route after Promontory's xHCI PEI, just before
    /// mapping its function 2 aperture. MSI FchPromontoryGpioPei
    /// 2885e4ae-09a5-4ec8-a908-60c4e4a92bac, 0x09dced37–0x09dced4d.
    pub fn enable_promontory_gpio<P: ConfigRegionAccess + Clone>(self, nbio: &Nbio<P>) {
        let devfn = fstart_pci::devfn(self.bridge.device(), self.bridge.function());
        if let Some(index) = super::logical_bridge(nbio.generation, devfn) {
            use crate::nbio::iohc::IohcBridgeCntl;
            super::bridge(nbio, index.into())
                .modify(IohcBridgeCntl::PROMONTORY_GPIO_ROUTE.val(0x61));
        }
    }
}

/// A link in Matisse's lane map: a trained one or a hotplug slot.
#[derive(Debug, Clone, Copy)]
struct SmuLink {
    core: u8,
    port: u8,
    lanes: u8,
    /// The board's speed for a hotplug slot; another link's is live.
    hotplug: Option<Speed>,
}

/// AM4 training output. No SMU, board slice, reset handler or NBIO borrow
/// survives PEI. DXE receives the root NBIO from the caller again.
pub struct TrainedPorts {
    ports: Vec<MappedPort, 16>,
    /// What Matisse's SMU hears of, in bridge order.
    links: Vec<SmuLink, 16>,
    /// Whether a physical port remains exposed for hotplug without training.
    hotplug: [bool; 16],
    early: Option<EarlyLink>,
}

impl TrainedPorts {
    pub fn ports(&self) -> &[MappedPort] {
        &self.ports
    }

    /// The firmware-confirmed chipset link, not an enumeration candidate.
    pub fn early_link(&self) -> Option<EarlyLink> {
        self.early
    }

    /// The links as Matisse's SMU takes them (SmuV11Dxe 0x1d18): the trained
    /// ones at their live speed, and the hotplug slots at the board's.
    pub fn mts_lane_map<P: ConfigRegionAccess + Clone>(&self, n: &Nbio<P>) -> MtsLaneMap {
        let mut map = MtsLaneMap::default();
        for link in &self.links {
            let speed = link.hotplug.unwrap_or_else(|| {
                let live = PcieCore::new(n, link.core)
                    .port_reg::<AM4_LC_CTL_290::Register>(link.port, 0x290)
                    .extract();
                [
                    (AM4_LC_CTL_290::GEN4, Speed::Gen4),
                    (AM4_LC_CTL_290::GEN3, Speed::Gen3),
                    (AM4_LC_CTL_290::GEN2, Speed::Gen2),
                ]
                .into_iter()
                .find_map(|(bit, speed)| live.is_set(bit).then_some(speed))
                .unwrap_or(Speed::Gen1)
            });
            if map.push(n.index, link.core, link.lanes, speed).is_err() {
                fstart_log::warn!(
                    "dxio: port {}.{} not in the SMU's lane map",
                    link.core,
                    link.port
                );
            }
        }
        map
    }

    /// PEI, after setting IOHC bus routes. A zero ID leaves it unchanged.
    pub fn set_subsystem_ids<P: ConfigRegionAccess + Clone>(
        &self,
        n: &Nbio<P>,
        subsystem: u32,
        hd_audio: u32,
    ) {
        if subsystem != 0 {
            for core in 0..2 {
                let c = PcieCore::new(n, core);
                c.write_strap(strap::SUBDID, subsystem >> 16);
                c.write_strap(strap::SUBVID, subsystem & 0xffff);
            }
        }
        nbio_am4::subsystem_ids(n, subsystem, hd_audio);
    }

    /// I/O-die work corresponding to the first PCI I/O installation (DXE).
    /// Run once after initial enumeration, before generic PCIe link setup.
    /// The caller specifies slot/clock/AER policy in requester-ID space.
    pub fn pcie_init<P: ConfigRegionAccess + Clone>(
        &self,
        n: &Nbio<P>,
        policy: impl Fn(PciAddress) -> PortPolicy,
    ) -> (ClockRequests, PcieInit<'_>) {
        n.pulse_self_reset();
        for port in &self.ports {
            if let Some(watts) = policy(fstart_pci::address(0, n.bus(), port.devfn)).slot_power_w {
                slot_power(&PcieCore::new(n, port.core), port.port, watts);
            }
        }
        clear_iohc_ras_status(n);
        for core in 0..2 {
            clock_gating(&PcieCore::new(n, core));
        }
        let mut clocks = ClockMap([None; 5]);
        for port in &self.ports {
            let p = policy(fstart_pci::address(0, n.bus(), port.devfn));
            aer(&PcieCore::new(n, port.core), port.port, p.aer);
            clocks.add(port, p);
        }
        (clocks.write(n), PcieInit { links: self })
    }
}

/// The core write lock is available only after the initial DXE programming.
pub struct PcieInit<'p> {
    links: &'p TrainedPorts,
}

impl PcieInit<'_> {
    /// Program the L1 exit latency of a root port with a listed chipset
    /// function below it, before the generic ASPM pass (MSI RVA 0x5500).
    pub fn l1_exit_latency<P: ConfigRegionAccess + Clone>(&self, n: &Nbio<P>, pci: &PciEcam) {
        const L1_EXIT_LATENCY_STRAP: u16 = 0xe9;
        for port in self.links.ports.iter().filter(|p| p.trained) {
            let bridge = fstart_pci::address(0, n.bus(), port.devfn);
            let chipset_below = pci.devices().any(|address| {
                address != bridge
                    && pci.device(address).is_some_and(|dev| {
                        dev.vendor_id() == 0x1022
                            && CHIPSET_L1_EXIT_LATENCY.contains(&dev.device_id())
                    })
                    && pci
                        .device_path(address)
                        .is_some_and(|path| path.first() == Some(&bridge))
            });
            if chipset_below {
                PcieCore::new(n, port.core)
                    .write_strap(strap::port(L1_EXIT_LATENCY_STRAP, port.port), 5);
            }
        }
    }

    /// Keep the chipset xHCI's chipset-specific LTR values, if the generic
    /// PCIe pass enabled LTR on that path. The MSI DXE special case never
    /// applies these endpoint values to non-xHCI functions below the chipset.
    pub fn chipset_ltr(&self, pci: &PciEcam) {
        use fstart_pci::{
            PCI_EXP_DEVCTL2, PCI_EXPRESS_DEVICE_CONTROL_2, PCI_EXT_CAP_ID_LTR,
            PCI_LTR_MAX_LATENCIES as Ltr,
        };
        let Some(link) = self.links.early_link() else {
            return;
        };
        for address in pci.devices() {
            if address == link.bridge
                || !pci
                    .device_path(address)
                    .is_some_and(|path| path.first() == Some(&link.bridge))
            {
                continue;
            }
            let Some(dev) = pci.device(address) else {
                continue;
            };
            if dev.read32(8) >> 8 != 0x0c0330 {
                continue;
            }
            if let Some((cap, _)) = dev.pcie_capability()
                && cap + PCI_EXP_DEVCTL2 <= 0xfe
                && PCI_EXPRESS_DEVICE_CONTROL_2::LTR.is_set(dev.read16(cap + PCI_EXP_DEVCTL2))
                && let Some(ltr) = dev
                    .find_extended_capability(PCI_EXT_CAP_ID_LTR)
                    .filter(|&off| off <= 0xff8)
            {
                // MSI 0x85d0: 1 × 32^4 ns for both traffic classes. Only
                // touch the two standard latency fields, not reserved bits.
                let latency = Ltr::SNOOP_VALUE.val(1)
                    + Ltr::NO_SNOOP_VALUE.val(1)
                    + Ltr::SNOOP_SCALE.val(4)
                    + Ltr::NO_SNOOP_SCALE.val(4);
                dev.write32(ltr + 4, latency.modify(dev.read32(ltr + 4)));
            }
        }
    }

    /// Consume the DXE token after the last link-policy writes.
    pub fn lock<P: ConfigRegionAccess + Clone>(self, n: &Nbio<P>) {
        for core in 0..2 {
            PcieCore::new(n, core)
                .core_reg::<pcie::Cntl::Register>(core_reg::PCIE_CTL)
                .modify(pcie::Cntl::HWINIT_WR_LOCK::SET);
        }
        for port in &self.links.ports {
            if port.trained || self.links.hotplug[port.remap_index()] {
                finish_root_config(n, port);
            }
        }
    }
}

/// One board-specific GPIO action after the AM4 firmware's common GPIO26
/// reset. `id` is the heap's board reset selector (0 is reported as 0x80).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResetAction {
    pub id: u8,
    pub state: ResetState,
    pub pin: Pin,
    pub high: bool,
}

/// GPIO26 and the board reset rows of the single AM4 FCH.
pub struct FchPerst<'w> {
    acpi: &'w dyn Window,
    resets: &'w [ResetAction],
    released: bool,
}

impl<'w> FchPerst<'w> {
    /// # Safety
    /// `acpi` is the AM4 FCH's ACPI-MMIO window; GPIO26 and each board row
    /// are valid, caller-owned pads already configured for reset.
    pub unsafe fn new(acpi: &'w dyn Window, resets: &'w [ResetAction]) -> Self {
        Self {
            acpi,
            resets,
            released: false,
        }
    }

    /// AmdNbioPciePei 0x09e4eb56. AmdCpmOemInitPeim 0x09f0e9e2 sets
    /// MSI PCD 0x2e7 to 1, suppressing the one-time 10 ms pulse.
    fn drive(acpi: &dyn Window, state: ResetState) {
        let pin = PERST_PINS[0];
        let mux = Window::reg::<u8, ()>(&acpi, pin.iomux());
        mux.set(1);
        Window::reg::<u32, gpio::Control::Register>(&acpi, pin.control()).modify(
            gpio::Control::PULL_UP::CLEAR
                + gpio::Control::PULL_DOWN::CLEAR
                + gpio::Control::OUTPUT_ENABLE::SET
                + gpio::Control::OUTPUT.val(u32::from(state == ResetState::Deassert)),
        );
        mux.set(0);
    }
}

impl PcieReset for FchPerst<'_> {
    fn release(&mut self, _: u8, _: u8) {
        if !self.released {
            self.released = true;
            Self::drive(self.acpi, ResetState::Deassert);
        }
    }

    fn request(&mut self, _: u8, _: u8, id: u32, state: ResetState) {
        Self::drive(self.acpi, state);
        let id = id.to_le_bytes()[0];
        for row in self
            .resets
            .iter()
            .filter(|row| row.id == id && row.state == state)
        {
            gpio::write(&self.acpi, row.pin, row.high);
        }
    }
}

/// The PEI hooks borrow the hardware only while DXIO is training.
pub struct PortSetup<'a, 'e, P, R> {
    nbio: &'a Nbio<P>,
    board: &'a [Engine<'e>],
    reset: R,
    ports: Vec<MappedPort, 16>,
    early_routing: Option<PciAddress>,
    early_processed: bool,
}

impl<'a, 'e, P: ConfigRegionAccess + Clone, R: PcieReset> PortSetup<'a, 'e, P, R> {
    /// The handle is the single AM4 root port's NBIO.
    pub fn new(nbio: &'a Nbio<P>, board: &'a [Engine<'e>], reset: R) -> Self {
        Self {
            nbio,
            board,
            reset,
            ports: Vec::new(),
            early_routing: None,
            early_processed: false,
        }
    }

    /// Train the single AM4 DXIO unit, then perform the PEI handoff.
    pub async fn train<M: SmuMessages + ?Sized, T: Timer + ?Sized>(
        mut self,
        unit: &mut Unit<'_, M>,
        timer: &T,
        dxio_policy: &DxioPolicy,
        nbio_policy: &NbioPolicy,
    ) -> Result<TrainedPorts, DxioError> {
        dxio::train(
            self.nbio.generation,
            core::slice::from_mut(unit),
            &mut self,
            timer,
            dxio_policy,
        )
        .await?;
        Ok(self.finish(nbio_policy))
    }

    fn pcie(&self, port: &MappedPort) -> Option<&PcieEngine> {
        self.board.get(port.engine).and_then(Engine::pcie_config)
    }

    fn early_port(&self) -> Option<(&MappedPort, &PcieEngine)> {
        self.ports
            .iter()
            .filter_map(|p| {
                self.pcie(p)
                    .filter(|config| config.early_train)
                    .map(|config| (p, config))
            })
            .max_by_key(|(p, _)| p.engine)
    }

    pub(super) fn finish(self, policy: &NbioPolicy) -> TrainedPorts {
        let n = self.nbio;
        hide_bridges(n);
        for p in &self.ports {
            if self.pcie(p).is_some_and(|config| exposed(p, config)) {
                show_bridge(n, p.bridge.into());
            }
        }
        nbio_am4::nbif_init(n, policy);
        for core in 0..2 {
            post_training_core_ssp(
                &PcieCore::new(n, core),
                CORE_P_CTL::F15_14.val(1) + CORE_P_CTL::BIT6::SET,
            );
        }
        // AmdNbioPciePei 0x09e49188. These apply even when the
        // attached device did not train.
        for p in &self.ports {
            let c = PcieCore::new(n, p.core);
            if let Some(config) = self.pcie(p).filter(|config| exposed(p, config)) {
                finish_exposed_port(&c, p, config);
            }
            c.port_reg::<AM4_LC_CTL_290::Register>(p.port, 0x290)
                .modify(AM4_LC_CTL_290::BIT29::CLEAR);
            c.port_reg::<LC_CTL6::Register>(p.port, port::LC_CTL6)
                .modify(LC_CTL6::L1_POWERDOWN::SET);
        }
        let early = self
            .early_port()
            .filter(|(p, _)| p.trained)
            .and_then(|(p, cfg)| {
                Some(EarlyLink {
                    bridge: fstart_pci::address(0, n.bus(), p.devfn),
                    // AM4 has one unit; the validated board order is heap order.
                    engine: u8::try_from(p.engine).ok()?,
                    speed: if cfg.max_speed == Speed::Auto {
                        Speed::Gen3
                    } else {
                        cfg.max_speed
                    },
                })
            });
        let mut hotplug = [false; 16];
        for p in &self.ports {
            hotplug[p.remap_index()] = self
                .pcie(p)
                .and_then(|c| c.hotplug)
                .is_some_and(|h| h.kind.keeps_bridge());
        }
        let mut ports: Vec<&MappedPort, 16> = self.ports.iter().collect();
        ports.sort_unstable_by_key(|p| p.bridge);
        let links = ports
            .into_iter()
            .filter_map(|p| {
                let hotplug = self
                    .pcie(p)
                    .filter(|c| c.hotplug.is_some_and(|h| h.kind.keeps_bridge()))
                    .map(|c| c.max_speed);
                (p.trained || hotplug.is_some()).then(|| SmuLink {
                    core: p.core,
                    port: p.port,
                    lanes: self.board[p.engine].lanes.count(),
                    hotplug,
                })
            })
            .collect();
        TrainedPorts {
            ports: self.ports,
            links,
            hotplug,
            early,
        }
    }
}

impl<P: ConfigRegionAccess + Clone, R: PcieReset> Hooks for PortSetup<'_, '_, P, R> {
    type Error = DxioError;

    fn mapped(&mut self, unit: &UnitView<'_>) -> Result<(), DxioError> {
        // A repeated physical slot replaces the wrapper's earlier record.
        let mut slots = [None; 16];
        for port in map_ports(self.nbio.generation, self.board, unit) {
            slots[port.remap_index()] = Some(port);
        }
        let fresh: Vec<_, 16> = slots.into_iter().flatten().collect();
        self.ports = assign_ports(self.nbio, self.board, &fresh).collect::<Result<_, _>>()?;
        // The firmware's wrapper visitors use logical bridge order, not
        // the physical slot order in the remap register bank.
        self.ports.sort_unstable_by_key(|p| (p.core, p.bridge));
        for core in 0..2 {
            let c = PcieCore::new(self.nbio, core);
            for p in self.ports.iter().filter(|p| p.core == core) {
                if let Some(pcie) = self.pcie(p) {
                    before_reconfig(&c, p.port, pcie);
                }
            }
            before_reconfig_core(&c);
        }
        Ok(())
    }

    fn configured(&mut self, _: &UnitView<'_>) -> Result<(), DxioError> {
        for core in 0..2 {
            let c = PcieCore::new(self.nbio, core);
            for p in self.ports.iter().filter(|p| p.core == core) {
                clear_tx_flush_disable(&c, p.port);
            }
            c.core_reg::<CORE_SDP_CTL::Register>(core_reg::SDP_CTL)
                .modify(CORE_SDP_CTL::PORT_ID.val(u32::from(core) + 2));
            set_rx_margin_and_ci(&c);
        }
        Ok(())
    }

    fn prepare_early_link(&mut self, unit: &UnitView<'_>) -> Option<usize> {
        let (port, _) = self.early_port()?;
        let engine = port.engine;
        let n = self.nbio;
        let bridge = fstart_pci::address(0, n.bus(), port.devfn);
        if self.early_processed {
            return None;
        }
        let engine = unit.board.iter().position(|&b| usize::from(b) == engine)?;
        // SAFETY: mapped root port owned by this pre-enumeration flow.
        let link_status = unsafe { ConfigRegister::<_>::new(n.pci_ref(), bridge, 0x68) };
        let status = (link_status.get() >> 16) as u16;
        if status == u16::MAX || !fstart_pci::PCI_EXPRESS_LINK_STATUS::DLL_ACTIVE.is_set(status) {
            return None;
        }
        self.early_processed = true;
        // SAFETY: the single-root AM4 flow has not assigned any subordinate
        // buses yet and owns the temporary bus-2 mapping.
        let buses = unsafe {
            ConfigRegister::<_, fstart_pci::PCI_BRIDGE_BUSES::Register>::new(
                n.pci_ref(),
                bridge,
                fstart_pci::PCI_PRIMARY_BUS,
            )
        };
        use fstart_pci::PCI_BRIDGE_BUSES as Buses;
        buses.modify(Buses::SECONDARY.val(2) + Buses::SUBORDINATE.val(2));
        self.early_routing = Some(bridge);
        Some(engine)
    }

    fn early_link_bdf(&self) -> Result<Option<u16>, DxioError> {
        let Some(bridge) = self.early_routing else {
            return Ok(None);
        };
        // SAFETY: prepare_early_link owns the mapping to bus 2 until
        // clear_early_link. The switch case cannot use that direct BDF.
        let id = unsafe {
            self.nbio
                .pci_ref()
                .read(PciAddress::new(bridge.segment(), 2, 0, 0), 0)
        };
        if id as u16 == 0x10B5 {
            return Err(DxioError::EarlyLinkSwitch);
        }
        Ok(Some(fstart_pci::bdf(2, 0, 0)))
    }

    fn clear_early_link(&mut self) {
        let Some(bridge) = self.early_routing.take() else {
            return;
        };
        // SAFETY: the same private mapping as prepare_early_link.
        use fstart_pci::PCI_BRIDGE_BUSES as Buses;
        unsafe {
            ConfigRegister::<_, Buses::Register>::new(
                self.nbio.pci_ref(),
                bridge,
                fstart_pci::PCI_PRIMARY_BUS,
            )
        }
        .modify(Buses::SECONDARY.val(0) + Buses::SUBORDINATE.val(0));
    }

    fn training_result(&mut self, unit: &UnitView<'_>) {
        for (e, &board) in unit.engines.iter().zip(unit.board) {
            if let Some(port) = self
                .ports
                .iter_mut()
                .find(|p| p.engine == usize::from(board))
            {
                port.trained = e.pcie_training_succeeded();
            }
        }
    }

    fn perst(&mut self, unit: &UnitView<'_>, reply: &[u32; crate::smu::ARGUMENT_COUNT]) {
        let state = match reply[2] {
            0 => ResetState::Assert,
            1 => ResetState::Deassert,
            _ => return,
        };
        let id = if reply[3] == 0 { 0x80 } else { reply[3] };
        self.reset.request(unit.socket, unit.die, id, state);
    }

    fn release_all(&mut self) {
        self.reset.release(self.nbio.socket, 0);
    }
}
