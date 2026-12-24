// SPDX-License-Identifier: MIT OR Apache-2.0
//! One retained MPIO controller, NOT one PCI root. The caller must bind
//! aliases first. Backing RAM is permanently reserved, including on error.

extern crate alloc;

use super::{
    ancillary::Ancillary,
    ask::{self, Ask, Port},
    mailbox::{self, Mailbox, Poll},
};
use crate::{dxio::DmaBuffer, smn::SmnAccess};
use alloc::boxed::Box;
use core::{marker::PhantomData, num::NonZeroU32};
use fstart_core::services::Timer;
use heapless::Vec;
use tock_registers::{
    LocalRegisterCopy, fields::FieldValue, interfaces::Readable, register_bitfields,
};
use zerocopy::FromBytes;

pub const MAX_PORTS: usize = 32;
/// Oversized receive allocation with separate ancillary storage and guards.
/// Firmware gets no allocation length: never use a narrowly sized stack buffer.
pub const DMA_SIZE: usize = 0x10000;
const ANCILLARY_OFFSET: usize = 0x8000;
const ASK_BYTES: usize = size_of::<Ask>();
/// The DMA window: [`DmaBuffer`] of [`DMA_SIZE`] bytes.
pub type Dma = DmaBuffer;
pub type CacheSync = unsafe fn(*const u8, usize);

register_bitfields![u32,
    Global [
        SKIP_VETTING OFFSET(0) NUMBITS(1) [],
        USE_PHY_SRAM OFFSET(6) NUMBITS(1) [],
        VALID_PHY_FW OFFSET(7) NUMBITS(1) []
    ],
    Transfer [
        SELECTED OFFSET(0) NUMBITS(1) [],
        TO_MPIO OFFSET(1) NUMBITS(1) []
    ],
    /// GLOBAL_CONFIG's second argument, 32 bits: what MPIO gates and
    /// powers off on its own.
    pub Power [
        CLOCK_GATING OFFSET(0) NUMBITS(1) [],
        STATIC_POWER_GATING OFFSET(1) NUMBITS(1) [],
        REFCLK_SHUTDOWN OFFSET(2) NUMBITS(1) [],
        PMA_CLOCK_GATING OFFSET(5) NUMBITS(1) []
    ],
    /// WRITE_STRAP's first argument, 32 bits.
    pub(in crate::dxio) Strap [
        INDEX OFFSET(0) NUMBITS(16) [],
        /// The core, in its die's numbering.
        INSTANCE OFFSET(16) NUMBITS(8) []
    ]
];

#[derive(Clone, Copy)]
pub struct Config<'a> {
    pub port: Port,
    pub phy: &'a [u32],
    pub speed: &'a [u32],
}

/// What the MPIOs do differently.
pub trait Family {
    /// EXT_ATTRIBUTES is sent for an empty table too, with a null address.
    const SENDS_EMPTY_ATTRIBUTES: bool;
    /// # Safety
    /// The caller owns this family's controller and all its aliases, verified
    /// the selected firmware interface, and no previous command or foreign
    /// DMA can still be active.
    unsafe fn mailbox(&self, poll: Poll) -> Mailbox;
}
/// The MPIO of the RS dies and Phoenix.
pub struct Rs {
    encoding: mailbox::Encoding,
}
impl Family for Rs {
    const SENDS_EMPTY_ATTRIBUTES: bool = false;
    unsafe fn mailbox(&self, poll: Poll) -> Mailbox {
        // SAFETY: the caller's.
        unsafe { Mailbox::new_with_encoding(poll, self.encoding) }
    }
}
impl Default for Rs {
    fn default() -> Self {
        Self {
            encoding: mailbox::Encoding::Retained,
        }
    }
}
/// The MPIO of the Brh dies.
#[derive(Default)]
pub struct Brh;
impl Family for Brh {
    // Turin openSIL SendAncData runs even for an empty table. V241 passes a
    // null address and zero length before the first ASK.
    const SENDS_EMPTY_ATTRIBUTES: bool = true;
    unsafe fn mailbox(&self, poll: Poll) -> Mailbox {
        // SAFETY: the caller's.
        unsafe { Mailbox::new_brh(poll) }
    }
}

pub struct Prepared<F> {
    asks: Vec<Ask, MAX_PORTS>,
    ancillary: Ancillary,
    psp_vetting: bool,
    /// GLOBAL_CONFIG's second argument ([`Power`]).
    power: u32,
    family: F,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Empty,
    Capacity,
    Overlap,
    Unsupported,
    Buffer,
    Lanes(ask::Error),
    BrhLanes(crate::dxio::brh::Error),
    Ancillary(super::ancillary::Error),
    Mailbox(mailbox::Error),
    Receipt(u16, u32),
    Guard,
}
impl From<mailbox::Error> for Error {
    fn from(e: mailbox::Error) -> Self {
        Self::Mailbox(e)
    }
}

impl Prepared<Rs> {
    /// Complete preflight: no mailbox or DMA access, no silently lost port.
    pub fn new(instance: u8, roots: &[u8], ports: &[Config<'_>]) -> Result<Self, Error> {
        Self::prepare(instance, ports, |port, ancillary| {
            crate::dxio::rs::build(roots, port, ancillary)
                .map(|(_, ask)| ask)
                .map_err(Error::Lanes)
        })
    }

    /// Rs also uses ASK+14h/+15h for the discovered connector indices
    /// (S4056 V241 AmdNbioPei OEM properties 34h/35h).
    pub fn new_with_ubm(
        ios: &[u8],
        fixed: &[Config<'_>],
        endpoints: &[crate::dxio::ubm::Endpoint],
    ) -> Result<Self, Error> {
        Self::append_ubm(fixed, endpoints, |rows| Self::new(0, ios, rows))
    }

    /// The ASKs and the attribute stream of a die whose module encodes
    /// both itself.
    pub(in crate::dxio) fn encoded(asks: &[Ask], attributes: Ancillary) -> Result<Self, Error> {
        if asks.is_empty() {
            return Err(Error::Empty);
        }
        Ok(Self {
            asks: Vec::from_slice(asks).map_err(|_| Error::Capacity)?,
            ancillary: attributes,
            psp_vetting: true,
            power: 0,
            family: Rs::default(),
        })
    }
    pub fn with_encoding(mut self, encoding: mailbox::Encoding) -> Self {
        self.family.encoding = encoding;
        self
    }
}

impl Prepared<Brh> {
    /// One live Brh mailbox group's fixed PCIe inputs, after wrapper
    /// discovery. UBM/OCP discovery, EQ overrides and retimers are not a
    /// substitute for fixed rows and are not accepted by this entry point.
    pub fn new_brh(
        instance: u8,
        wrappers: &[crate::dxio::brh::Wrapper],
        ports: &[Config<'_>],
    ) -> Result<Self, Error> {
        if ports.iter().any(|row| row.port.kind != ask::Kind::Pcie) {
            return Err(Error::Unsupported);
        }
        Self::prepare_brh(instance, wrappers, ports)
    }

    fn prepare_brh(
        instance: u8,
        wrappers: &[crate::dxio::brh::Wrapper],
        ports: &[Config<'_>],
    ) -> Result<Self, Error> {
        if ports
            .iter()
            .any(|row| row.port.early_train || !row.phy.is_empty() || !row.speed.is_empty())
        {
            return Err(Error::Unsupported);
        }
        Self::prepare(instance, ports, |port, ancillary| {
            crate::dxio::brh::build(wrappers, port, ancillary)
                .map(|(_, ask)| ask)
                .map_err(Error::BrhLanes)
        })
    }

    /// Append cold-discovered DFCs to fixed PCIe rows and fill the
    /// connector indices in the same ASK allocation. No runtime hotplug.
    pub fn new_brh_with_ubm(
        wrappers: &[crate::dxio::brh::Wrapper],
        fixed: &[Config<'_>],
        endpoints: &[crate::dxio::ubm::Endpoint],
    ) -> Result<Self, Error> {
        if fixed.iter().any(|row| row.port.kind != ask::Kind::Pcie) {
            return Err(Error::Unsupported);
        }
        Self::append_ubm(fixed, endpoints, |rows| {
            Self::prepare_brh(0, wrappers, rows)
        })
    }
}

impl<F: Default> Prepared<F> {
    fn append_ubm<'a>(
        fixed: &[Config<'a>],
        endpoints: &[crate::dxio::ubm::Endpoint],
        prepare: impl FnOnce(&[Config<'a>]) -> Result<Self, Error>,
    ) -> Result<Self, Error> {
        let mut rows = Vec::<_, MAX_PORTS>::new();
        rows.extend_from_slice(fixed).map_err(|_| Error::Capacity)?;
        for endpoint in endpoints {
            rows.push(Config {
                port: endpoint.port,
                phy: &[],
                speed: &[],
            })
            .map_err(|_| Error::Capacity)?;
        }
        let mut prepared = prepare(&rows)?;
        for (ask, endpoint) in prepared.asks[fixed.len()..].iter_mut().zip(endpoints) {
            ask.set_connector(endpoint.hfc, endpoint.dfc);
        }
        Ok(prepared)
    }

    fn prepare(
        instance: u8,
        ports: &[Config<'_>],
        encode: impl Fn(&Port, u16) -> Result<Ask, Error>,
    ) -> Result<Self, Error> {
        if ports.is_empty() {
            return Err(Error::Empty);
        }
        if ports.len() > MAX_PORTS {
            return Err(Error::Capacity);
        }
        let mut result = Self {
            asks: Vec::new(),
            ancillary: Ancillary::new(instance),
            psp_vetting: true,
            power: 0,
            family: F::default(),
        };
        let mut used = [false; 256];
        for config in ports {
            // This owner has no asynchronous hotplug/interrupt service yet.
            // Do not accept a policy whose background DMA it cannot manage.
            if config.port.hotplug != 0 {
                return Err(Error::Unsupported);
            }
            for lane in
                config.port.start.min(config.port.end)..=config.port.start.max(config.port.end)
            {
                if core::mem::replace(&mut used[usize::from(lane)], true) {
                    return Err(Error::Overlap);
                }
            }
            let index = result
                .ancillary
                .add(&config.port, config.phy, config.speed)
                .map_err(Error::Ancillary)?;
            let ask = encode(&config.port, index)?;
            result.asks.push(ask).map_err(|_| Error::Capacity)?;
        }
        Ok(result)
    }
}

impl<F> Prepared<F> {
    /// What MPIO gates and powers off on its own: nothing unless the die's
    /// module says so.
    pub fn with_power(mut self, power: FieldValue<u32, Power::Register>) -> Self {
        self.power = power.value;
        self
    }
    /// Explicit firmware-policy selection. Siena's donor enables vetting;
    /// public Onyx sets CfgSkipPspMessage=1. This is not an error fallback.
    pub fn with_psp_vetting(mut self, enabled: bool) -> Self {
        self.psp_vetting = enabled;
        self
    }
}

// The phases of a [`Session`]: what MPIO completed, NOT a claim that
// individual links trained. Inspect each returned ASK's low status nibble and
// actual device visibility.

/// Nothing sent yet.
pub struct Fresh;
/// MPIO has the ASKs.
pub struct Submitted;
/// MPIO placed the ports: straps go in now, before configure latches them.
pub struct Mapped;
pub struct Configured;
/// Past MPIO's own reset step: the board's PERST# is next.
pub struct Perst;
pub struct Trained;

/// The phases SETUP_LINK enters, with an ASK snapshot MPIO returned.
pub trait Returned {
    /// SETUP_LINK's argument.
    const PHASE: u32;
}
impl Returned for Mapped {
    const PHASE: u32 = mailbox::phase::MAP;
}
impl Returned for Configured {
    const PHASE: u32 = mailbox::phase::CONFIGURE;
}
impl Returned for Perst {
    const PHASE: u32 = mailbox::phase::PERST;
}
impl Returned for Trained {
    const PHASE: u32 = mailbox::phase::TRAIN;
}

/// The controller of the family `F` in the phase `S`.
///
/// Every request takes the session: a completed one gives it back, or ends it
/// after the last ASKs. Neither a rejection, timeout nor malformed DMA result
/// grants permission to reuse RAM or construct a fresh controller session.
pub struct Session<A, F, S> {
    /// Boxed: a phase moves the session, and the ASKs are large.
    link: Box<Link<A, F>>,
    phase: PhantomData<S>,
}

/// The mailbox and what goes through it, in any phase.
struct Link<A, F> {
    smn: A,
    mailbox: Mailbox,
    dma: Dma,
    prepared: Prepared<F>,
    sync: CacheSync,
    idle_reads: NonZeroU32,
}

impl<A: SmnAccess, F: Family> Session<A, F, Fresh> {
    /// # Safety
    /// BSP-exclusive ownership of the entire controller and ALL alias views,
    /// not just this root path. No prior unresolved operation. The backing
    /// allocation remains reserved until reset, even if this object is dropped
    /// or an operation times out. `sync` must publish CPU writes AND invalidate
    /// stale CPU lines after device completion; compiler fences are not enough.
    /// The retained firmware/PHY images and the ABI of `F` must be verified.
    pub unsafe fn new(
        smn: A,
        dma: Dma,
        prepared: Prepared<F>,
        sync: CacheSync,
        poll: Poll,
        idle_reads: NonZeroU32,
    ) -> Result<Self, Error> {
        if dma.len() != DMA_SIZE
            || dma.phys(0) == 0
            || dma.phys(0) & 63 != 0
            || dma.as_ptr() as usize & 63 != 0
        {
            return Err(Error::Buffer);
        }
        // SAFETY: the caller's.
        let mailbox = unsafe { prepared.family.mailbox(poll) };
        Ok(Self {
            link: Box::new(Link {
                smn,
                mailbox,
                dma,
                prepared,
                sync,
                idle_reads,
            }),
            phase: PhantomData,
        })
    }
    /// Conservative defaults plus the explicitly selected PSP-vetting policy.
    /// Save/restore and loopback remain off, power gating too unless
    /// [`Prepared::with_power`] selected it.
    pub async fn submit(mut self, timer: &dyn Timer) -> Result<Session<A, F, Submitted>, Error> {
        let link = &mut *self.link;
        fstart_log::info!("mpio: acquire initial idle");
        link.mailbox
            .wait_idle(&link.smn, timer, link.idle_reads)
            .await
            .map_err(|error| link.failure(1, "initial idle", error))?;
        for offset in (0..DMA_SIZE).step_by(64) {
            link.dma.write(offset, &[0xa5; 64]);
        }
        // Populate BOTH buffers before any operation can expose a pointer.
        for (i, ask) in link.prepared.asks.iter().enumerate() {
            link.dma.write(i * ASK_BYTES, ask.bytes());
        }
        link.dma
            .write(ANCILLARY_OFFSET, link.prepared.ancillary.bytes());
        let mut global = LocalRegisterCopy::<u32, Global::Register>::new(0);
        global.write(
            Global::USE_PHY_SRAM::SET
                + Global::VALID_PHY_FW::SET
                + Global::SKIP_VETTING.val(u32::from(!link.prepared.psp_vetting)),
        );
        link.exchange(
            mailbox::msg::GLOBAL_CONFIG,
            [global.get(), link.prepared.power, 0, 0, 0, 0],
            timer,
        )
        .await?;
        let dwords = link.prepared.ancillary.dwords();
        if dwords != 0 || F::SENDS_EMPTY_ATTRIBUTES {
            let address = if dwords == 0 {
                0
            } else {
                link.dma.phys(ANCILLARY_OFFSET)
            };
            link.exchange(
                mailbox::msg::EXT_ATTRIBUTES,
                [0, address, dwords, 0, 0, 0],
                timer,
            )
            .await?;
        }
        link.send_asks(timer).await?;
        Ok(self.enter())
    }
}

impl<A, F, S: Returned> Session<A, F, S> {
    /// The ASKs as MPIO returned them after this phase.
    pub fn asks(&self) -> &[Ask] {
        &self.link.prepared.asks
    }
}

impl<A: SmnAccess, F> Link<A, F> {
    fn cache(&self) {
        // SAFETY: constructor's allocation and cache-coherency contract.
        unsafe { (self.sync)(self.dma.as_ptr(), DMA_SIZE) };
    }
    fn guards(&self) -> Result<(), Error> {
        let ask_end = self.prepared.asks.len() * ASK_BYTES;
        let anc_end = ANCILLARY_OFFSET + self.prepared.ancillary.bytes().len();
        let mut bytes = [0u8; 64];
        for offset in (0..DMA_SIZE).step_by(bytes.len()) {
            self.dma.read(offset, &mut bytes);
            for (i, &byte) in bytes.iter().enumerate() {
                let at = offset + i;
                if at >= ask_end && !(ANCILLARY_OFFSET..anc_end).contains(&at) && byte != 0xa5 {
                    return Err(Error::Guard);
                }
            }
        }
        Ok(())
    }
    async fn exchange(
        &mut self,
        command: u16,
        args: [u32; 6],
        timer: &dyn Timer,
    ) -> Result<[u32; 6], Error> {
        // No cache reads on error.
        self.cache();
        fstart_log::info!(
            "mpio: cmd={:#x} args=[{:#x},{:#x},{:#x},{:#x},{:#x},{:#x}]",
            command,
            args[0],
            args[1],
            args[2],
            args[3],
            args[4],
            args[5]
        );
        let reply = unsafe { self.mailbox.request(&self.smn, command, args, timer).await }
            .map_err(|error| self.failure(command, "request", error))?;
        fstart_log::info!(
            "mpio: cmd={:#x} reply=[{:#x},{:#x},{:#x},{:#x},{:#x},{:#x}]",
            command,
            reply[0],
            reply[1],
            reply[2],
            reply[3],
            reply[4],
            reply[5]
        );
        self.mailbox
            .wait_idle(&self.smn, timer, self.idle_reads)
            .await
            .map_err(|error| self.failure(command, "idle", error))?;
        self.cache();
        self.guards()?;
        Ok(reply)
    }
    fn failure(&self, command: u16, stage: &str, error: mailbox::Error) -> Error {
        let name = match error {
            mailbox::Error::ReadyTimeout => "ready-timeout",
            mailbox::Error::CompletionTimeout => "completion-timeout",
            mailbox::Error::IdleTimeout => "idle-timeout",
            mailbox::Error::Unavailable => "unavailable",
            mailbox::Error::Rejected(_) => "rejected",
            _ => "protocol",
        };
        fstart_log::error!(
            "mpio: cmd={:#x} {} {} control={:#x}; NO retry/DMA release",
            command,
            stage,
            name,
            self.smn.reg(mailbox::CONTROL).get()
        );
        for i in 0..6 {
            fstart_log::error!(
                "mpio: pending arg{}={:#x}",
                i,
                self.smn.reg(mailbox::ARGUMENTS.offset(i * 4)).get()
            );
        }
        Error::Mailbox(error)
    }
    async fn send_asks(&mut self, timer: &dyn Timer) -> Result<(), Error> {
        for (i, ask) in self.prepared.asks.iter().enumerate() {
            self.dma.write(i * ASK_BYTES, ask.bytes());
        }
        let mut flags = LocalRegisterCopy::<u32, Transfer::Register>::new(0);
        flags.write(Transfer::SELECTED::SET + Transfer::TO_MPIO::SET);
        let reply = self
            .exchange(
                mailbox::msg::TRANSFER_ASK,
                [
                    0,
                    self.dma.phys(0),
                    flags.get(),
                    0,
                    self.prepared.asks.len() as u32,
                    0,
                ],
                timer,
            )
            .await?;
        if reply[0] != 1 {
            return Err(Error::Receipt(mailbox::msg::TRANSFER_ASK, reply[0]));
        }
        Ok(())
    }
}

impl<A: SmnAccess, F, S> Session<A, F, S> {
    fn enter<T>(self) -> Session<A, F, T> {
        Session {
            link: self.link,
            phase: PhantomData,
        }
    }
    /// SETUP_LINK to the phase `T`, then its ASK snapshot.
    async fn setup_link<T: Returned>(
        mut self,
        timer: &dyn Timer,
    ) -> Result<Session<A, F, T>, Error> {
        let link = &mut *self.link;
        link.exchange(mailbox::msg::SETUP_LINK, [T::PHASE, 0, 0, 0, 0, 0], timer)
            .await?;
        // The S8040's msg3 consumer ignores reply argument0; completion is the
        // transport status plus idle. Never reinterpret it as a byte count.
        link.exchange(
            mailbox::msg::GET_ASK,
            [0, link.dma.phys(0), 0, 0, 0, 0],
            timer,
        )
        .await?;
        for (i, ask) in link.prepared.asks.iter_mut().enumerate() {
            let mut bytes = [0; ASK_BYTES];
            link.dma.read(i * ASK_BYTES, &mut bytes);
            *ask = Ask::read_from_bytes(&bytes).map_err(|_| Error::Buffer)?;
            if ask.kind().is_none() {
                return Err(Error::Buffer);
            }
        }
        Ok(self.enter())
    }
}

impl<A: SmnAccess, F> Session<A, F, Submitted> {
    pub async fn map(self, timer: &dyn Timer) -> Result<Session<A, F, Mapped>, Error> {
        self.setup_link(timer).await
    }
}

impl<A: SmnAccess, F> Session<A, F, Mapped> {
    /// The caller must bind the map results and program the port remaps
    /// first.
    pub async fn configure(self, timer: &dyn Timer) -> Result<Session<A, F, Configured>, Error> {
        self.setup_link(timer).await
    }
}

impl<A: SmnAccess> Session<A, Rs, Mapped> {
    /// Write strap `index` of the PCIe core `instance`, in the die's own
    /// numbering of its cores ([`crate::dxio::rs::strap::instance`] is the
    /// RS die's).
    pub async fn write_strap(
        mut self,
        instance: u8,
        index: u16,
        value: u32,
        timer: &dyn Timer,
    ) -> Result<Self, Error> {
        let strap = (Strap::INSTANCE.val(instance.into()) + Strap::INDEX.val(index.into())).value;
        self.link
            .exchange(mailbox::msg::WRITE_STRAP, [strap, value, 0, 0, 0, 0], timer)
            .await?;
        Ok(self)
    }
}

impl<A: SmnAccess> Session<A, Brh, Mapped> {
    /// Program populated Brh wrappers once before CONFIGURE, except for
    /// wrappers carrying a link already trained by the ABL.
    pub async fn configure_brh_cores(
        mut self,
        bindings: &[ask::Binding],
        early_cores: &[u8],
        timer: &dyn Timer,
    ) -> Result<Self, Error> {
        use crate::dxio::brh::ports::{BONUS_CORE, WRAPPER_STRAPS, strap_instance};
        let mut cores = [false; BONUS_CORE as usize + 1];
        for binding in bindings {
            cores[strap_instance(binding).ok_or(Error::Unsupported)?] = true;
        }
        for &core in early_cores {
            *cores.get_mut(usize::from(core)).ok_or(Error::Unsupported)? = false;
        }
        for (core, active) in cores.into_iter().enumerate() {
            if active {
                for &(index, value) in WRAPPER_STRAPS {
                    let strap =
                        (Strap::INSTANCE.val(core as u32) + Strap::INDEX.val(index.into())).value;
                    self.link
                        .exchange(mailbox::msg::WRITE_STRAP, [strap, value, 0, 0, 0, 0], timer)
                        .await?;
                }
            }
        }
        Ok(self)
    }
}

impl<A: SmnAccess, F> Session<A, F, Configured> {
    pub async fn perst(self, timer: &dyn Timer) -> Result<Session<A, F, Perst>, Error> {
        self.setup_link(timer).await
    }
}

impl<A: SmnAccess, F> Session<A, F, Perst> {
    /// The caller must first release physical PERST and wait for the board's
    /// required stable reset/refclock interval.
    pub async fn train(self, timer: &dyn Timer) -> Result<Session<A, F, Trained>, Error> {
        self.setup_link(timer).await
    }
}

impl<A: SmnAccess> Session<A, Brh, Perst> {
    /// Release a cold UBM DFC's own PERST# after the board reset. The
    /// controller is already past CONFIGURE and its PERST callout.
    pub async fn release_ubm_perst(
        mut self,
        rb: u8,
        wrapper: u8,
        port: u8,
        timer: &dyn Timer,
    ) -> Result<Self, Error> {
        if rb >= 8 || wrapper > 1 || port >= 9 {
            return Err(Error::Unsupported);
        }
        let selector =
            0x0200_0000 | (u32::from(rb) << 16) | (u32::from(wrapper) << 8) | u32::from(port);
        self.link
            .exchange(mailbox::msg::UBM_PERST, [selector, 0, 0, 0, 0, 0], timer)
            .await?;
        Ok(self)
    }
}

impl<A: SmnAccess, F> Session<A, F, Trained> {
    fn set_logical_bridges(&mut self, ids: &[Option<u8>]) -> Result<(), Error> {
        if ids.len() != self.link.prepared.asks.len() {
            return Err(Error::Buffer);
        }
        for (ask, id) in self.link.prepared.asks.iter_mut().zip(ids) {
            if let Some(id) = id {
                if ask.kind() != Some(ask::Kind::Pcie) {
                    return Err(Error::Buffer);
                }
                ask.set_logical_bridge(*id).map_err(Error::Lanes)?;
            }
        }
        Ok(())
    }

    /// Send the trained ASKs back with their logical bridges and end the
    /// session, for a die with neither hotplug nor UBM: no UPDATE_LINK.
    pub(in crate::dxio) async fn return_asks(
        mut self,
        ids: &[Option<u8>],
        timer: &dyn Timer,
    ) -> Result<(A, Mailbox), Error> {
        self.set_logical_bridges(ids)?;
        self.link.send_asks(timer).await?;
        Ok((self.link.smn, self.link.mailbox))
    }

    /// Send the trained ASKs back with their logical bridges and end the
    /// session. IDs must come from actual trained-result/device-map binding, NOT
    /// from requested devfn or fuse-filtered root ordinals. SATA has no LBID.
    pub async fn update(mut self, ids: &[Option<u8>], timer: &dyn Timer) -> Result<(), Error> {
        self.set_logical_bridges(ids)?;
        self.link.send_asks(timer).await?;
        self.link
            .exchange(mailbox::msg::UPDATE_LINK, [0; 6], timer)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
