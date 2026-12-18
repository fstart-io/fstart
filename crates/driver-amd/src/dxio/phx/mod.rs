// SPDX-License-Identifier: MIT OR Apache-2.0
//! MPIO on the Phoenix die (Phoenix, Phoenix2, Hawk Point): the RS MPIO
//! protocol ([`super::mpio`]: the mailbox at SMN 0x0C9109C8, its doorbell
//! at 0x0C910554, the ASK, the map/configure/PERST/train phases), with
//! what Phoenix does differently, after openSIL `Mpio/Phx` (3mdeb
//! 68ea1160, the code coreboot ran on Framework 16 unit 516):
//!
//! - the board's lanes are package lanes, which [`LaneMap`] turns into PHY
//!   lanes (`FixupLaneMappingForFP8`); the ASK takes PHY lanes;
//! - two wrappers, GPP0 on PHY lanes 0-19 and GPP1 on 20-27, six ports
//!   each, neither reversed;
//! - GLOBAL_CONFIG's second word enables MPIO's power management
//!   ([`POWER`]);
//! - EXT_ATTRIBUTES carries strap lists ([`ancillary`]), not PHY records;
//! - straps go to instance = wrapper ([`strap`]);
//! - a port is placed by its wrapper-local port ID: its physical bridge is
//!   `wrapper * 6 + port`, its devfn is written to that bridge's remap
//!   register at IOHC 0xB8 ([`remap`]), and its logical bridge (the IOHC
//!   bridge control index) is the devfn's place in [`NATIVE_DEVFNS`];
//! - after training the ASKs go back unchanged, without UPDATE_LINK.
//!
//! The request ID goes in bits 19:8 as openSIL writes it (`0x304` for a
//! posted SETUP_LINK); the vendor BIOS writes `(id & 0xff) << 8`. openSIL's
//! encoding is the one the unit's log shows accepted with status 1.
//!
//! [`Controller`] runs the phases as a typestate; the register work around
//! them is [`pcie`]'s.
use super::mpio::{
    ask::{self, Ask, Kind, Lane, LinkSpeed, Mapping, Status},
    mailbox::Poll,
    session::{self, CacheSync, Dma, Prepared, Session},
};
use crate::ccx::phx::Silicon;
use crate::smn::SmnAccess;
use core::{marker::PhantomData, num::NonZeroU32};
use fstart_core::services::Timer;
use heapless::Vec;

pub mod ancillary;
pub mod pcie;
mod post;
pub use post::{NvmeEndpoint, Post};
pub mod strap;

/// Root-port bridges of the die: six per wrapper.
pub const MAX_PORTS: usize = 12;
pub const PORTS_PER_WRAPPER: u8 = 6;
/// The PHY lanes of GPP0 and GPP1 (openSIL `PHX_GPP0_*`, `PHX_GFX_*`); the
/// DXIO lanes are the PHY lanes.
pub const WRAPPERS: [(u8, u8); 2] = [(0, 19), (20, 27)];
/// Each physical bridge's devfn by default (openSIL `DefaultPortDevMap`):
/// bridge `wrapper * 6 + port`. A devfn's index here is the logical bridge
/// that serves it.
pub const NATIVE_DEVFNS: [u8; MAX_PORTS] = [
    0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16,
];
/// GLOBAL_CONFIG's power management word (FW16 4.05 `AmdNbioPei`: `0xc1 | 0x27`):
/// clock gating, static power gating, refclk shutdown, and PMA clock gating.
pub const POWER: u32 = 1 | 1 << 1 | 1 << 2 | 1 << 5;
/// An ASK's link state after training (openSIL `LINK_TRAINED`).
pub const TRAINED: u32 = 6;

/// How the package's lanes reach the PHY (openSIL
/// `FixupLaneMappingForFP8`): Phoenix and Hawk Point's FP7/FP8 put
/// package lanes 8 and up 8 PHY lanes further and reverse 0-7; Phoenix2
/// moves 4-5 and 12-19 up by four. AM5 is not covered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaneMap {
    Phoenix,
    Phoenix2,
}
impl LaneMap {
    pub const fn of(silicon: Silicon) -> Self {
        match silicon {
            Silicon::Phoenix2A0 => Self::Phoenix2,
            _ => Self::Phoenix,
        }
    }
    /// The PHY lanes of package lanes `start..=end` (descending for a
    /// reversed port), or `None` if the port crosses a moved block.
    pub fn phy(self, start: u8, end: u8) -> Option<(u8, u8)> {
        match self {
            Self::Phoenix => {
                let up = |lane: u8| if lane >= 8 { lane + 8 } else { lane };
                let (start, end) = (up(start), up(end));
                if start <= 7 {
                    if end > 7 {
                        return None;
                    }
                    Some((7 - start, 7 - end))
                } else if end <= 7 {
                    None
                } else {
                    Some((start, end))
                }
            }
            Self::Phoenix2 => {
                let up = |lane: u8| match lane {
                    12..=19 | 4..=5 => lane + 4,
                    _ => lane,
                };
                Some((up(start), up(end)))
            }
        }
    }
}

pub use fstart_pci::pcie::Aspm;

/// A board's PCIe port, as coreboot's `drivers/amd/opensil/mpio` chip
/// describes it: package lanes, the root port's devfn, ASPM, clock PM and
/// its FCH clock request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Port {
    pub start: u8,
    pub end: u8,
    pub device: u8,
    pub function: u8,
    pub aspm: Aspm,
    /// Enable PCI-PM and ASPM L1.1/L1.2 substates (`MpioCfgPointsPhx.c`).
    pub l1ss: bool,
    pub clock_pm: bool,
    /// Leave the link to the OS on S0i3 exit: MPIO doesn't retrain it
    /// (`0x24` action 3, the vendor's per-board `$A33` port list). Set it
    /// where the OS powers the slot back on (D3cold), or MPIO waits out
    /// its link timeout on every resume.
    pub skip_s0i3_retrain: bool,
    /// The FCH GPP clock request line (CLK_REQn) of the port's reference
    /// clock. MPIO doesn't take it: the FCH's clock setup does.
    pub clk_req: u8,
}

/// The policy openSIL takes from its MPIO input blocks for the strap
/// lists and the port setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub aer: bool,
    pub ecrc: bool,
    pub acs: bool,
    pub ltr: bool,
    pub atomics: bool,
    pub ari: bool,
    /// Data Link Feature capability and exchange (`AmdDlfCapEnV2`,
    /// `AmdDlfExEnV2`).
    pub dlf_capability: bool,
    pub dlf_exchange: bool,
    pub ten_bit_tag: bool,
    /// Subsystem vendor, device of every root port.
    pub subsystem: (u16, u16),
    /// Append the enabled USB4-over-PCIe ASKs (lanes 30 and 34, Gen1)
    /// and their controller strap lists (openSIL `Usb4LaneNumberCfgPhx` +
    /// `MpioCfgAddUsb4CtrllerStrapList`).
    pub usb4_pcie: [bool; 2],
}
impl Policy {
    /// What coreboot's lotus port ran: openSIL's Phoenix defaults
    /// (`MpioInitPhx.c`, Kconfig) with coreboot's `mpio_params_config`
    /// (AER, ARI, atomics, subsystem 1022:1453).
    pub const OPENSIL: Self = Self {
        aer: true,
        ecrc: false,
        acs: true,
        ltr: true,
        atomics: true,
        ari: true,
        dlf_capability: true,
        dlf_exchange: true,
        ten_bit_tag: true,
        subsystem: (0x1022, 0x1453),
        usb4_pcie: [false; 2],
    };
}

/// A board port on the die: its PHY lanes, wrapper and slot number
/// (coreboot numbers the ports from 1 in board order).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Engine {
    pub port: Port,
    pub phy: (u8, u8),
    pub wrapper: u8,
    pub slot: u8,
}
impl Engine {
    pub const fn first(&self) -> u8 {
        if self.phy.0 < self.phy.1 {
            self.phy.0
        } else {
            self.phy.1
        }
    }
    pub const fn last(&self) -> u8 {
        if self.phy.0 < self.phy.1 {
            self.phy.1
        } else {
            self.phy.0
        }
    }
    pub const fn devfn(&self) -> u8 {
        fstart_pci::devfn(self.port.device, self.port.function)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// No port, or more than the die has bridges.
    Count,
    /// A port crosses a moved lane block or a wrapper.
    Lanes(u8),
    /// Two ports share a lane or a devfn.
    Overlap(u8),
    /// A devfn that is no root port's.
    Devfn(u8),
    Ask(ask::Error),
    Ancillary,
    Session(session::Error),
    /// An ASK MPIO returned that matches no board port, or one port
    /// placed twice.
    Unmatched,
}

/// The board's ports resolved for the die, their ASKs and attribute
/// stream: what goes to MPIO. No hardware access.
pub struct Plan {
    engines: Vec<Engine, MAX_PORTS>,
    prepared: Prepared,
}
impl Plan {
    pub fn new(map: LaneMap, ports: &[Port], policy: &Policy) -> Result<Self, Error> {
        if ports.is_empty() || ports.len() > MAX_PORTS {
            return Err(Error::Count);
        }
        let mut engines: Vec<Engine, MAX_PORTS> = Vec::new();
        let mut lanes = 0u32;
        for (slot, &port) in (1..).zip(ports) {
            let phy = map
                .phy(port.start, port.end)
                .ok_or(Error::Lanes(port.start))?;
            let (first, last) = (phy.0.min(phy.1), phy.0.max(phy.1));
            let wrapper = WRAPPERS
                .iter()
                .position(|&(lo, hi)| (lo..=hi).contains(&first))
                .ok_or(Error::Lanes(port.start))? as u8;
            if last > WRAPPERS[usize::from(wrapper)].1 {
                return Err(Error::Lanes(port.start));
            }
            let span = ((1u64 << (last - first + 1)) - 1) << first;
            let span = span as u32;
            if lanes & span != 0 {
                return Err(Error::Overlap(port.start));
            }
            lanes |= span;
            let engine = Engine {
                port,
                phy,
                wrapper,
                slot,
            };
            if !NATIVE_DEVFNS.contains(&engine.devfn()) {
                return Err(Error::Devfn(engine.devfn()));
            }
            if engines.iter().any(|e| e.devfn() == engine.devfn()) {
                return Err(Error::Overlap(port.start));
            }
            // Capacity checked above.
            let _ = engines.push(engine);
        }
        let (stream, indices, usb4_indices) =
            ancillary::build_with_usb4(policy, &engines).map_err(|_| Error::Ancillary)?;
        let mut asks: Vec<Ask, { MAX_PORTS + 2 }> = Vec::new();
        for (engine, &index) in engines.iter().zip(&indices) {
            let mapping = Mapping {
                root_index: 0,
                wrapper: engine.wrapper,
                start: engine.first(),
                end: engine.last(),
                reversed: engine.phy.0 > engine.phy.1,
            };
            let port = ask::Port {
                start: engine.phy.0,
                end: engine.phy.1,
                kind: Kind::Pcie,
                gpio_group: 0,
                present: true,
                device: engine.port.device,
                function: engine.port.function,
                // openSIL's `MpioGenSpeedWorkaround`: Gen4 for "max".
                max_speed: LinkSpeed::Gen4,
                target_speed: LinkSpeed::Auto,
                compliance: false,
                early_train: false,
                hotplug: 0,
            };
            let ask = ask::encode(mapping, &port, index).map_err(Error::Ask)?;
            let _ = asks.push(ask);
        }
        for (lane, index) in [30u8, 34].into_iter().zip(usb4_indices) {
            if let Some(index) = index {
                let mapping = Mapping {
                    root_index: 0,
                    wrapper: 0,
                    start: lane,
                    end: lane,
                    reversed: false,
                };
                let port = ask::Port {
                    start: lane,
                    end: lane,
                    kind: Kind::Pcie,
                    gpio_group: 0,
                    present: true,
                    device: 0,
                    function: 0,
                    max_speed: LinkSpeed::Gen1,
                    target_speed: LinkSpeed::Auto,
                    compliance: false,
                    early_train: false,
                    hotplug: 0,
                };
                let ask = ask::encode(mapping, &port, index).map_err(Error::Ask)?;
                let _ = asks.push(ask);
            }
        }
        let prepared = Prepared::phoenix(&asks, &stream, POWER).map_err(Error::Session)?;
        Ok(Self { engines, prepared })
    }

    pub fn engines(&self) -> &[Engine] {
        &self.engines
    }
}

/// Where MPIO placed a board port: its physical bridge (`wrapper * 6 +
/// port`), the devfn the board asked for and the logical bridge serving it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    pub engine: Engine,
    /// The ASK's wrapper-local port.
    pub local: u8,
    pub bridge: u8,
    pub logical: u8,
    /// The ASK's state.
    pub state: u32,
}
impl Binding {
    pub const fn trained(&self) -> bool {
        self.state == TRAINED
    }
}

/// Match MPIO's `asks` to the board's `engines` (same order, as sent) and
/// place each (openSIL `MpioPortMapping`, `PcieMapPortPciAddress`). Trailing
/// USB4-over-PCIe ASKs (lanes 30 and 34) are skipped as in openSIL
/// `MpioMappingResults.c`.
pub fn bind(engines: &[Engine], asks: &[Ask]) -> Result<Vec<Binding, MAX_PORTS>, Error> {
    let Some(tunnels) = asks.get(engines.len()..) else {
        return Err(Error::Unmatched);
    };
    let lane = |ask: &Ask| ask.lane().read(Lane::START);
    let valid = match tunnels {
        [] => true,
        [one] => matches!(lane(one), 30 | 34),
        [first, second] => lane(first) == 30 && lane(second) == 34,
        _ => false,
    };
    if !valid {
        return Err(Error::Unmatched);
    }
    let mut bindings: Vec<Binding, MAX_PORTS> = Vec::new();
    for (engine, ask) in engines.iter().zip(asks) {
        if u32::from(engine.first()) != ask.lane().read(Lane::START) {
            return Err(Error::Unmatched);
        }
        let local = ask.status().read(Status::LOCAL_PORT_ID) as u8;
        if local >= PORTS_PER_WRAPPER {
            return Err(Error::Unmatched);
        }
        let bridge = engine.wrapper * PORTS_PER_WRAPPER + local;
        if bindings.iter().any(|b| b.bridge == bridge) {
            return Err(Error::Unmatched);
        }
        let logical = NATIVE_DEVFNS
            .iter()
            .position(|&d| d == engine.devfn())
            .ok_or(Error::Devfn(engine.devfn()))? as u8;
        let _ = bindings.push(Binding {
            engine: *engine,
            local,
            bridge,
            logical,
            state: ask.status().read(Status::STATE),
        });
    }
    Ok(bindings)
}

/// The devfn of every physical bridge (openSIL
/// `PcieSetPortPciAddressMapPhx`): the board's ports at theirs, the other
/// bridges at the unused native devfns, in order.
pub fn remap(bindings: &[Binding]) -> [u8; MAX_PORTS] {
    let mut table = [0u8; MAX_PORTS];
    for b in bindings {
        table[usize::from(b.bridge)] = b.engine.devfn();
    }
    let requested = table;
    let mut free = NATIVE_DEVFNS
        .iter()
        .copied()
        .filter(|d| !requested.contains(d));
    for slot in table.iter_mut().filter(|d| **d == 0) {
        *slot = free.next().unwrap_or(0);
    }
    table
}

/// Phases of [`Controller`].
pub struct Fresh;
pub struct Submitted;
pub struct Mapped;
pub struct Configured;
pub struct Reset;
pub struct Trained;

/// The die's MPIO controller through the phases openSIL's `MpioEarlyInitV1`
/// runs on Phoenix. A failed request poisons it: the DMA window stays the
/// firmware's and the boot stops.
pub struct Controller<A, S> {
    session: Session<A>,
    engines: Vec<Engine, MAX_PORTS>,
    _phase: PhantomData<S>,
}

impl<A: SmnAccess> Controller<A, Fresh> {
    /// # Safety
    /// As [`Session::new`]: the BSP owns the controller, `dma` stays
    /// reserved until reset and `sync` makes it coherent.
    pub unsafe fn new(
        smn: A,
        dma: Dma,
        plan: Plan,
        sync: CacheSync,
        poll: Poll,
        idle_reads: NonZeroU32,
    ) -> Result<Self, Error> {
        let Plan { engines, prepared } = plan;
        // SAFETY: the caller's.
        let session = unsafe { Session::new(smn, dma, prepared, sync, poll, idle_reads) }
            .map_err(Error::Session)?;
        Ok(Self {
            session,
            engines,
            _phase: PhantomData,
        })
    }

    /// GLOBAL_CONFIG, EXT_ATTRIBUTES, TRANSFER_ASK.
    pub async fn submit(mut self, timer: &dyn Timer) -> Result<Controller<A, Submitted>, Error> {
        self.session.submit(timer).await.map_err(Error::Session)?;
        Ok(self.next())
    }
}

impl<A, S> Controller<A, S> {
    fn next<T>(self) -> Controller<A, T> {
        Controller {
            session: self.session,
            engines: self.engines,
            _phase: PhantomData,
        }
    }
    pub fn engines(&self) -> &[Engine] {
        &self.engines
    }
}

impl<A: SmnAccess> Controller<A, Submitted> {
    /// SETUP_LINK map, then the ports as MPIO placed them.
    pub async fn map(
        mut self,
        timer: &dyn Timer,
    ) -> Result<(Controller<A, Mapped>, Vec<Binding, MAX_PORTS>), Error> {
        self.session.advance(timer).await.map_err(Error::Session)?;
        let asks = self.session.asks().map_err(Error::Session)?;
        let bindings = bind(&self.engines, asks)?;
        Ok((self.next(), bindings))
    }
}

impl<A: SmnAccess> Controller<A, Mapped> {
    /// Strap `index` of `wrapper`: configure latches it.
    pub async fn write_strap(
        &mut self,
        wrapper: u8,
        index: u16,
        value: u32,
        timer: &dyn Timer,
    ) -> Result<(), Error> {
        self.session
            .write_strap_argument(strap::argument(wrapper, index), value, timer)
            .await
            .map_err(Error::Session)
    }
    /// SETUP_LINK configure and reconfigure.
    pub async fn configure(
        mut self,
        timer: &dyn Timer,
    ) -> Result<Controller<A, Configured>, Error> {
        self.session.advance(timer).await.map_err(Error::Session)?;
        Ok(self.next())
    }
}

impl<A: SmnAccess> Controller<A, Configured> {
    /// SETUP_LINK PERST: MPIO's own reset step. The slots' PERST# is the
    /// FCH's, next.
    pub async fn perst(mut self, timer: &dyn Timer) -> Result<Controller<A, Reset>, Error> {
        self.session.advance(timer).await.map_err(Error::Session)?;
        Ok(self.next())
    }
}

impl<A: SmnAccess> Controller<A, Reset> {
    /// SETUP_LINK train and enumerate, then the trained ports.
    pub async fn train(
        mut self,
        timer: &dyn Timer,
    ) -> Result<(Controller<A, Trained>, Vec<Binding, MAX_PORTS>), Error> {
        self.session.advance(timer).await.map_err(Error::Session)?;
        let asks = self.session.asks().map_err(Error::Session)?;
        let bindings = bind(&self.engines, asks)?;
        Ok((self.next(), bindings))
    }
}

impl<A: SmnAccess> Controller<A, Trained> {
    /// The trained ASKs back to MPIO.
    pub async fn finish(
        self,
        resets: &[crate::fch::songshan::Perst],
        timer: &dyn Timer,
    ) -> Result<Post<A>, Error> {
        let (smn, mailbox) = self
            .session
            .return_asks(timer)
            .await
            .map_err(Error::Session)?;
        let mut post = Post { smn, mailbox };
        post.reset_policy(resets, timer).await;
        Ok(post)
    }
}
