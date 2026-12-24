// SPDX-License-Identifier: MIT OR Apache-2.0
//! MPIO on the PHX and HPT dies (Phoenix, Hawk Point): the RS MPIO
//! protocol ([`super::mpio`]: the mailbox at SMN 0x0C9109C8, its doorbell
//! at 0x0C910554, the ASK, the map/configure/PERST/train phases), with
//! what the Phoenix die does differently:
//!
//! - the board's lanes are package lanes, which the plan turns into PHY
//!   lanes (`phy`); the ASK takes PHY lanes;
//! - two wrappers, GPP0 on PHY lanes 0-19 and GPP1 on 20-27, six ports
//!   each, neither reversed;
//! - GLOBAL_CONFIG's second word enables MPIO's power management
//!   ([`session::Power`]), and the PSP's vetting is skipped;
//! - EXT_ATTRIBUTES carries strap lists (`ancillary`), not PHY records;
//! - straps go to instance = wrapper (`strap`);
//! - a port is placed by its wrapper-local port ID: its physical bridge is
//!   `wrapper * 6 + port`, its devfn is written to that bridge's remap
//!   register at IOHC 0xB8 (`remap`), and its logical bridge (the IOHC
//!   bridge control index) is the devfn's place in `NATIVE_DEVFNS`;
//! - after training each board port's ASK carries its logical bridge ID
//!   back to MPIO, without UPDATE_LINK.
//!
//! The request ID goes in bits 19:8 (`0x304` for a posted SETUP_LINK),
//! which MPIO accepts with status 1; the vendor firmware writes
//! `(id & 0xff) << 8`.
//!
//! [`Controller`] runs the phases as a typestate, each with the die's
//! register work around it ([`pcie`]).
use super::mpio::{
    ancillary::Ancillary,
    ask::{self, Ask, Kind, Lane, LinkSpeed, Mapping, Status},
    mailbox::Poll,
    session::{self, CacheSync, Dma, Fresh, Mapped, Perst, Power, Prepared, Rs, Session, Trained},
};
use crate::ccx::phx::Silicon;
use crate::smn::Smn;
use core::num::NonZeroU32;
use fstart_core::services::Timer;
use fstart_pci::ConfigRegionAccess;
use heapless::Vec;

mod ancillary;
pub mod pcie;
mod post;
pub use post::{MAX_RESET_RECORDS, NvmeEndpoint, Post};
mod strap;

/// Root-port bridges of the die: six per wrapper.
pub const MAX_PORTS: usize = 12;
pub const PORTS_PER_WRAPPER: u8 = 6;
/// The PHY lanes of GPP0 and GPP1; the DXIO lanes are the PHY lanes.
pub const WRAPPERS: [(u8, u8); 2] = [(0, 19), (20, 27)];
/// Each physical bridge's devfn out of reset: bridge `wrapper * 6 + port`. A devfn's index here is the logical bridge
/// that serves it.
const NATIVE_DEVFNS: [u8; MAX_PORTS] = [
    0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16,
];
/// An ASK's link state after training.
const TRAINED: u32 = 6;

/// How the FP7 and FP8 packages bring the lanes of the PHX and HPT dies to
/// the PHY: package lanes 0-7 are PHY lanes 7-0 and package lanes 8-19 are
/// PHY lanes 16-27. The PHX2 and HPT2 dies bring them out otherwise, which
/// [`Controller::new`] refuses; the AM5 package is not covered.
///
/// The PHY lanes of package lanes `start..=end` (descending for a reversed
/// port), or `None` if the port crosses from one block to the other or
/// leaves the package.
const fn phy(start: u8, end: u8) -> Option<(u8, u8)> {
    match (start, end) {
        (0..=7, 0..=7) => Some((7 - start, 7 - end)),
        (8..=19, 8..=19) => Some((start + 8, end + 8)),
        _ => None,
    }
}

/// Whether `silicon`'s package brings the lanes out as [`phy`] has them.
const fn mapped_by_phy(silicon: Silicon) -> bool {
    match silicon {
        Silicon::PhoenixA0 | Silicon::PhoenixA1 | Silicon::PhoenixA2 | Silicon::HawkPointA2 => true,
        Silicon::Phoenix2A0 | Silicon::HawkPoint2A0 => false,
    }
}

/// A clock request line of the FCH: `CLK_REQn#` gates the reference clock
/// output `GPP_CLKn`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ClkReq {
    Line0,
    Line1,
    Line2,
    Line3,
    Line4,
    Line5,
    Line6,
}

/// What a board says of a port's CLKREQ#. The NBIO's crossbar, the FCH's
/// clock outputs, the port's L1 substates and its ACPI power resource all
/// follow from it. Not [`crate::dxio::ClockRequest`], which is the DXIO
/// firmware's code and has pins this FCH doesn't.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockRequest {
    /// The slot's CLKREQ# is this line, as the board's schematic or its
    /// vendor's firmware has it: the line gates its clock output and is
    /// routed to the port. With `l1_substates` the link may enter L1.1 and
    /// L1.2, whose entry and exit are signalled on the line.
    Line { line: ClkReq, l1_substates: bool },
    /// The board's wiring isn't known. Nothing is programmed from a guess:
    /// the port has no L1 substates, and since the crossbar and the FCH's
    /// clock control each hold every line, both stay as they are.
    Unknown,
}
impl ClockRequest {
    pub const fn line(self) -> Option<ClkReq> {
        match self {
            Self::Line { line, .. } => Some(line),
            Self::Unknown => None,
        }
    }
    pub const fn l1_substates(self) -> bool {
        matches!(
            self,
            Self::Line {
                l1_substates: true,
                ..
            }
        )
    }
}

/// A board's PCIe port: package lanes, the root port's devfn and its
/// clock request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Port {
    pub start: u8,
    pub end: u8,
    pub device: u8,
    pub function: u8,
    /// Leave the link to the OS on S0i3 exit: MPIO doesn't retrain it
    /// (`0x24` action 3, for the ports the vendor firmware lists). Set it
    /// where the OS powers the slot back on (D3cold), or MPIO waits out
    /// its link timeout on every resume.
    pub skip_s0i3_retrain: bool,
    /// MPIO doesn't take it: the FCH's clock setup and the port registers
    /// do.
    pub clock: ClockRequest,
    /// What the slot can supply its card, in watts: the root port's Slot
    /// Power Limit. `None` where the board has no figure: the limit stays
    /// as the port has it.
    pub slot_power_w: Option<u8>,
}

/// A board port on the die: its PHY lanes, wrapper and slot number
/// (the ports are numbered from 1 in board order).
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
    /// A die whose package brings the lanes out another way.
    Die,
    /// A port crosses a moved lane block or a wrapper.
    Lanes(u8),
    /// Two ports share a lane, a devfn or a clock request line.
    Overlap(u8),
    /// Some ports state their clock request line and others don't: the
    /// crossbar can't be written for a part of them.
    Clocks,
    /// A devfn that is no root port's.
    Devfn(u8),
    Ask(ask::Error),
    Ancillary,
    Session(session::Error),
    /// An S0i3 reset pad is invalid for the FCH or has a drive strength
    /// above the 2-bit control field.
    Reset,
    /// An ASK MPIO returned that matches no board port, or one port
    /// placed twice.
    Unmatched,
}

/// The board's ports resolved for the die, their ASKs and attribute
/// stream: what goes to MPIO. No hardware access.
pub struct Plan {
    engines: Vec<Engine, MAX_PORTS>,
    prepared: Prepared<Rs>,
}
impl Plan {
    /// The plan for a board's `ports`. `usb4_pcie` says which of the two
    /// USB4 routers tunnels PCIe: each of those gets an ASK of its own
    /// (lanes 30 and 34, Gen1) and its controller strap list.
    pub fn new(ports: &[Port], usb4_pcie: [bool; 2]) -> Result<Self, Error> {
        if ports.is_empty() || ports.len() > MAX_PORTS {
            return Err(Error::Count);
        }
        let lines = ports.iter().filter_map(|port| port.clock.line()).count();
        if lines != 0 && lines != ports.len() {
            return Err(Error::Clocks);
        }
        let mut engines: Vec<Engine, MAX_PORTS> = Vec::new();
        let mut lanes = 0u32;
        for (slot, &port) in (1..).zip(ports) {
            let phy = phy(port.start, port.end).ok_or(Error::Lanes(port.start))?;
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
            // A line gates one clock output and names one bridge in the
            // crossbar.
            let line = port.clock.line();
            if engines.iter().any(|e| {
                e.devfn() == engine.devfn() || (line.is_some() && e.port.clock.line() == line)
            }) {
                return Err(Error::Overlap(port.start));
            }
            // Capacity checked above.
            let _ = engines.push(engine);
        }
        let (stream, indices, usb4_indices) =
            ancillary::build(usb4_pcie, &engines).map_err(|_| Error::Ancillary)?;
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
                // The die's ports reach Gen4: that is their maximum.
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
        let attributes = Ancillary::of(&stream).map_err(|_| Error::Ancillary)?;
        let prepared = Prepared::encoded(&asks, attributes)
            .map_err(Error::Session)?
            .with_psp_vetting(false)
            .with_power(
                Power::CLOCK_GATING::SET
                    + Power::STATIC_POWER_GATING::SET
                    + Power::REFCLK_SHUTDOWN::SET
                    + Power::PMA_CLOCK_GATING::SET,
            );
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
/// place each. The USB4-over-PCIe ASKs after them (lanes 30 and 34) have
/// no board port and are skipped.
fn bind(engines: &[Engine], asks: &[Ask]) -> Result<Vec<Binding, MAX_PORTS>, Error> {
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

/// The devfn of every physical bridge: the board's ports at theirs, the other
/// bridges at the unused native devfns, in order.
fn remap(bindings: &[Binding]) -> [u8; MAX_PORTS] {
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

/// The die's MPIO controller through its phases, in the order MPIO takes
/// them, each with the die's register work around it ([`pcie`]). A failed
/// request ends it: the DMA window stays the firmware's and the boot stops.
pub struct Controller<P, S> {
    session: Session<Smn<P>, Rs, S>,
    smn: Smn<P>,
    engines: Vec<Engine, MAX_PORTS>,
}

/// The controller with the ports as MPIO placed them.
pub struct MappedController<P> {
    controller: Controller<P, Mapped>,
    ports: Vec<Binding, MAX_PORTS>,
}

impl<P: ConfigRegionAccess + Clone> Controller<P, Fresh> {
    /// The controller of the die `silicon`, for a plan: of a die whose
    /// lanes the plan's PHY lanes are (`phy`).
    ///
    /// # Safety
    /// As [`Session::new`]: the BSP owns the controller, `dma` stays
    /// reserved until reset and `sync` makes it coherent. The BSP also
    /// owns the die's PCIe core, port and IOHC registers, which the phases
    /// write through `smn`.
    pub unsafe fn new(
        silicon: Silicon,
        smn: Smn<P>,
        dma: Dma,
        plan: Plan,
        sync: CacheSync,
        poll: Poll,
        idle_reads: NonZeroU32,
    ) -> Result<Self, Error> {
        if !mapped_by_phy(silicon) {
            return Err(Error::Die);
        }
        let Plan { engines, prepared } = plan;
        // SAFETY: the caller's.
        let session = unsafe { Session::new(smn.clone(), dma, prepared, sync, poll, idle_reads) }
            .map_err(Error::Session)?;
        Ok(Self {
            session,
            smn,
            engines,
        })
    }

    /// GLOBAL_CONFIG, EXT_ATTRIBUTES and TRANSFER_ASK, then SETUP_LINK
    /// map: the ports as MPIO placed them ([`MappedController::ports`]), and each
    /// physical bridge's devfn in the IOHC's remap registers.
    pub async fn map(self, timer: &dyn Timer) -> Result<MappedController<P>, Error> {
        let session = self.session.submit(timer).await.map_err(Error::Session)?;
        let session = session.map(timer).await.map_err(Error::Session)?;
        let ports = bind(&self.engines, session.asks())?;
        pcie::remap(&self.smn, &remap(&ports));
        let controller = Controller {
            session,
            smn: self.smn,
            engines: self.engines,
        };
        Ok(MappedController { controller, ports })
    }
}

impl<P: ConfigRegionAccess> MappedController<P> {
    pub fn ports(&self) -> &[Binding] {
        &self.ports
    }

    /// Each mapped port's registers and Data Link Feature straps (GPP0
    /// then GPP1, highest port first), which SETUP_LINK configure and
    /// reconfigure latch; the cores' DPC and error setup after it; then
    /// SETUP_LINK PERST, MPIO's own reset step. The slots' PERST# is the
    /// board's, next. Also returns the ports whose DPC had triggered, as
    /// `(wrapper, port)`.
    pub async fn configure(
        self,
        timer: &dyn Timer,
    ) -> Result<(Controller<P, Perst>, Vec<(u8, u8), MAX_PORTS>), Error> {
        let Controller {
            mut session,
            smn,
            engines,
        } = self.controller;
        let mut order: Vec<&Binding, MAX_PORTS> = self.ports.iter().collect();
        order.sort_unstable_by_key(|b| (b.engine.wrapper, core::cmp::Reverse(b.local)));
        for b in order {
            pcie::before_configure(&smn, b);
            for (wrapper, index, value) in pcie::dlf_straps(b) {
                session = session
                    .write_strap(wrapper, index, value, timer)
                    .await
                    .map_err(Error::Session)?;
            }
        }
        let session = session.configure(timer).await.map_err(Error::Session)?;
        let triggered = pcie::after_configure(&smn, &self.ports);
        let session = session.perst(timer).await.map_err(Error::Session)?;
        let controller = Controller {
            session,
            smn,
            engines,
        };
        Ok((controller, triggered))
    }
}

/// The controller with the ports as MPIO trained them (in ASK order).
pub struct TrainedController<P> {
    controller: Controller<P, Trained>,
    ports: Vec<Binding, MAX_PORTS>,
}

impl<P: ConfigRegionAccess> Controller<P, Perst> {
    /// SETUP_LINK train and enumerate.
    pub async fn train(self, timer: &dyn Timer) -> Result<TrainedController<P>, Error> {
        let session = self.session.train(timer).await.map_err(Error::Session)?;
        let ports = bind(&self.engines, session.asks())?;
        let controller = Controller {
            session,
            smn: self.smn,
            engines: self.engines,
        };
        Ok(TrainedController { controller, ports })
    }
}

impl<P: ConfigRegionAccess> TrainedController<P> {
    /// The trained ASKs back to MPIO with each board port's logical bridge
    /// ID (trailing USB4-over-PCIe ASKs stay untouched), then the reset
    /// policy. Returns the post-training mailbox and the bound ports.
    pub async fn finish(
        self,
        resets: [Option<crate::fch::gpio::Perst>; MAX_RESET_RECORDS],
        timer: &dyn Timer,
    ) -> Result<(Post<Smn<P>>, Vec<Binding, MAX_PORTS>), Error> {
        if !resets.iter().flatten().all(|pad| pad.is_valid()) {
            return Err(Error::Reset);
        }
        let mut ids: Vec<Option<u8>, { MAX_PORTS + 2 }> =
            self.ports.iter().map(|b| Some(b.logical)).collect();
        ids.resize(self.controller.session.asks().len(), None)
            .map_err(|_| Error::Unmatched)?;
        let (smn, mailbox) = self
            .controller
            .session
            .return_asks(&ids, timer)
            .await
            .map_err(Error::Session)?;
        let mut post = Post { smn, mailbox };
        post.reset_policy(resets, timer).await;
        Ok((post, self.ports))
    }
}
