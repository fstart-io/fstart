// SPDX-License-Identifier: MIT OR Apache-2.0
//! One retained MPIO controller, NOT one PCI root. The caller must bind
//! aliases first. Backing RAM is permanently reserved, including on error.

use super::{
    ancillary::Ancillary,
    ask::{self, Ask, Port},
    mailbox::{self, Mailbox, Poll},
};
use crate::{dxio::DmaBuffer, smn::SmnAccess};
use core::num::NonZeroU32;
use fstart_core::services::Timer;
use heapless::Vec;
use tock_registers::{LocalRegisterCopy, interfaces::Readable, register_bitfields};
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
    ]
];

#[derive(Clone, Copy)]
pub struct Config<'a> {
    pub port: Port,
    pub phy: &'a [u32],
    pub speed: &'a [u32],
}

pub struct Prepared {
    asks: Vec<Ask, MAX_PORTS>,
    ancillary: Attributes,
    psp_vetting: bool,
    /// GLOBAL_CONFIG's second word, the power management (zero on RS and
    /// Brh, [`super::super::phx::POWER`] on Phoenix).
    power: u32,
    encoding: mailbox::Encoding,
    brh: bool,
}

/// What EXT_ATTRIBUTES sends: the RS records ([`Ancillary`]) or a stream
/// the SoC built itself (Phoenix's strap lists, [`super::super::phx`]).
enum Attributes {
    Records(Ancillary),
    Stream(Vec<zerocopy::little_endian::U32, { super::ancillary::MAX_DWORDS }>),
}
impl Attributes {
    fn bytes(&self) -> &[u8] {
        use zerocopy::IntoBytes;
        match self {
            Self::Records(records) => records.bytes(),
            Self::Stream(words) => words.as_slice().as_bytes(),
        }
    }
    fn dwords(&self) -> u32 {
        match self {
            Self::Records(records) => records.dwords(),
            Self::Stream(words) => words.len() as u32,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Empty,
    Capacity,
    Overlap,
    Unsupported,
    Buffer,
    State,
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

impl Prepared {
    /// Complete preflight: no mailbox or DMA access, no silently lost port.
    pub fn new(instance: u8, roots: &[u8], ports: &[Config<'_>]) -> Result<Self, Error> {
        Self::prepare(instance, ports, false, |port, ancillary| {
            ask::build(roots, port, ancillary)
                .map(|(_, ask)| ask)
                .map_err(Error::Lanes)
        })
    }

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
        Self::prepare(instance, ports, true, |port, ancillary| {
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

    /// Rs also uses ASK+14h/+15h for the discovered connector indices
    /// (S4056 V241 AmdNbioPei OEM properties 34h/35h).
    pub fn new_with_ubm(
        ios: &[u8],
        fixed: &[Config<'_>],
        endpoints: &[crate::dxio::ubm::Endpoint],
    ) -> Result<Self, Error> {
        Self::append_ubm(fixed, endpoints, |rows| Self::new(0, ios, rows))
    }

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
        brh: bool,
        encode: impl Fn(&Port, u16) -> Result<Ask, Error>,
    ) -> Result<Self, Error> {
        if ports.is_empty() {
            return Err(Error::Empty);
        }
        if ports.len() > MAX_PORTS {
            return Err(Error::Capacity);
        }
        let mut ancillary = Ancillary::new(instance);
        let mut result = Self {
            asks: Vec::new(),
            ancillary: Attributes::Stream(Vec::new()),
            psp_vetting: true,
            power: 0,
            encoding: mailbox::Encoding::Retained,
            brh,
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
            let index = ancillary
                .add(&config.port, config.phy, config.speed)
                .map_err(Error::Ancillary)?;
            let ask = encode(&config.port, index)?;
            result.asks.push(ask).map_err(|_| Error::Capacity)?;
        }
        result.ancillary = Attributes::Records(ancillary);
        Ok(result)
    }

    /// Phoenix's ASKs and attribute stream as [`super::super::phx`] built
    /// them, with the global configuration openSIL sends on Phoenix:
    /// vetting skipped (`CfgSkipPspMessage`), power management `power`,
    /// and the request in bits 19:8 as openSIL's `MpioServiceRequestCommon`
    /// writes it (the vendor writes the low byte only).
    pub(in crate::dxio) fn phoenix(
        asks: &[Ask],
        attributes: &[u32],
        power: u32,
    ) -> Result<Self, Error> {
        if asks.is_empty() {
            return Err(Error::Empty);
        }
        let mut stream = Vec::new();
        for &word in attributes {
            stream.push(word.into()).map_err(|_| Error::Capacity)?;
        }
        Ok(Self {
            asks: Vec::from_slice(asks).map_err(|_| Error::Capacity)?,
            ancillary: Attributes::Stream(stream),
            psp_vetting: false,
            power,
            encoding: mailbox::Encoding::Retained,
            brh: false,
        })
    }
    /// Explicit firmware-policy selection. Siena's donor enables vetting;
    /// public Onyx sets CfgSkipPspMessage=1. This is not an error fallback.
    pub fn with_psp_vetting(mut self, enabled: bool) -> Self {
        self.psp_vetting = enabled;
        self
    }
    pub fn with_encoding(mut self, encoding: mailbox::Encoding) -> Self {
        self.encoding = encoding;
        self
    }
}

/// Completed protocol phase, NOT a claim that individual links trained.
/// Inspect each returned ASK's low status nibble and actual device visibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Fresh,
    Submitted,
    Mapped,
    Configured,
    Perst,
    Trained,
    Updated,
    Poisoned,
}

pub struct Session<A> {
    smn: A,
    mailbox: Mailbox,
    dma: Dma,
    prepared: Prepared,
    sync: CacheSync,
    state: State,
    idle_reads: NonZeroU32,
}

impl<A: SmnAccess> Session<A> {
    /// # Safety
    /// BSP-exclusive ownership of the entire controller and ALL alias views,
    /// not just this root path. No prior unresolved operation. The backing
    /// allocation remains reserved until reset, even if this object is dropped
    /// or an operation times out. `sync` must publish CPU writes AND invalidate
    /// stale CPU lines after device completion; compiler fences are not enough.
    /// The retained firmware/PHY images and this Siena ABI must be verified.
    pub unsafe fn new(
        smn: A,
        dma: Dma,
        prepared: Prepared,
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
        Ok(Self {
            smn,
            mailbox: unsafe {
                if prepared.brh {
                    Mailbox::new_brh(poll)
                } else {
                    Mailbox::new_with_encoding(poll, prepared.encoding)
                }
            },
            dma,
            prepared,
            sync,
            state: State::Fresh,
            idle_reads,
        })
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn asks(&self) -> Result<&[Ask], Error> {
        match self.state {
            State::Mapped | State::Configured | State::Perst | State::Trained | State::Updated => {
                Ok(&self.prepared.asks)
            }
            _ => Err(Error::State),
        }
    }
    fn require(&self, expected: State) -> Result<(), Error> {
        if self.state == expected {
            Ok(())
        } else {
            Err(Error::State)
        }
    }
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
        // Fail closed throughout a compound operation. Neither a rejection,
        // timeout nor malformed DMA result grants permission to reuse RAM or
        // construct a fresh controller session. No cache reads on error.
        self.state = State::Poisoned;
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
    /// Conservative defaults plus the explicitly selected PSP-vetting policy.
    /// Power gating, save/restore and loopback remain off.
    pub async fn submit(&mut self, timer: &dyn Timer) -> Result<(), Error> {
        self.require(State::Fresh)?;
        self.state = State::Poisoned;
        fstart_log::info!("mpio: acquire initial idle");
        self.mailbox
            .wait_idle(&self.smn, timer, self.idle_reads)
            .await
            .map_err(|error| self.failure(1, "initial idle", error))?;
        for offset in (0..DMA_SIZE).step_by(64) {
            self.dma.write(offset, &[0xa5; 64]);
        }
        // Populate BOTH buffers before any operation can expose a pointer.
        for (i, ask) in self.prepared.asks.iter().enumerate() {
            self.dma.write(i * ASK_BYTES, ask.bytes());
        }
        self.dma
            .write(ANCILLARY_OFFSET, self.prepared.ancillary.bytes());
        let mut global = LocalRegisterCopy::<u32, Global::Register>::new(0);
        global.write(
            Global::USE_PHY_SRAM::SET
                + Global::VALID_PHY_FW::SET
                + Global::SKIP_VETTING.val(u32::from(!self.prepared.psp_vetting)),
        );
        self.exchange(
            mailbox::msg::GLOBAL_CONFIG,
            [global.get(), self.prepared.power, 0, 0, 0, 0],
            timer,
        )
        .await?;
        // Turin openSIL SendAncData runs even for an empty table. V241
        // passes a null address and zero length before the first ASK.
        let dwords = self.prepared.ancillary.dwords();
        if dwords != 0 || self.prepared.brh {
            let address = if dwords == 0 {
                0
            } else {
                self.dma.phys(ANCILLARY_OFFSET)
            };
            self.exchange(
                mailbox::msg::EXT_ATTRIBUTES,
                [0, address, dwords, 0, 0, 0],
                timer,
            )
            .await?;
        }
        self.send_asks(timer).await?;
        self.state = State::Submitted;
        Ok(())
    }
    /// Execute exactly the next phase, then retrieve its ASK snapshot.
    /// The caller must bind map results/program port remaps before Configure;
    /// after Perst it must release physical PERST and wait for the board's
    /// required stable reset/refclock interval before Train.
    pub async fn advance(&mut self, timer: &dyn Timer) -> Result<(), Error> {
        let (phase, next) = match self.state {
            State::Submitted => (mailbox::phase::MAP, State::Mapped),
            State::Mapped => (mailbox::phase::CONFIGURE, State::Configured),
            State::Configured => (mailbox::phase::PERST, State::Perst),
            State::Perst => (mailbox::phase::TRAIN, State::Trained),
            _ => return Err(Error::State),
        };
        self.exchange(mailbox::msg::SETUP_LINK, [phase, 0, 0, 0, 0, 0], timer)
            .await?;
        // NFX's msg3 consumer ignores reply argument0; completion is the
        // transport status plus idle. Never reinterpret it as a byte count.
        self.exchange(
            mailbox::msg::GET_ASK,
            [0, self.dma.phys(0), 0, 0, 0, 0],
            timer,
        )
        .await?;
        for (i, ask) in self.prepared.asks.iter_mut().enumerate() {
            let mut bytes = [0; ASK_BYTES];
            self.dma.read(i * ASK_BYTES, &mut bytes);
            *ask = Ask::read_from_bytes(&bytes).map_err(|_| Error::Buffer)?;
            if ask.kind().is_none() {
                return Err(Error::Buffer);
            }
        }
        self.state = next;
        Ok(())
    }
    /// Write strap `index` of `wrapper` on IOS `ios` ([`super::strap`]):
    /// after the map phase, before configure latches it.
    pub async fn write_strap(
        &mut self,
        ios: u8,
        wrapper: u8,
        index: u16,
        value: u32,
        timer: &dyn Timer,
    ) -> Result<(), Error> {
        self.require(State::Mapped)?;
        // Brh's strap indices/instance namespace are not Rs's. Reject
        // before issuing a command rather than reusing the wrong map.
        if self.prepared.brh {
            return Err(Error::Unsupported);
        }
        let strap = super::strap::argument(ios, wrapper, index);
        self.exchange(mailbox::msg::WRITE_STRAP, [strap, value, 0, 0, 0, 0], timer)
            .await?;
        self.state = State::Mapped;
        Ok(())
    }
    /// Program populated Brh wrappers once before CONFIGURE, except for
    /// wrappers carrying a link already trained by the ABL.
    pub async fn configure_brh_cores(
        &mut self,
        bindings: &[super::ports::Binding],
        early_cores: &[u8],
        timer: &dyn Timer,
    ) -> Result<(), Error> {
        use crate::dxio::brh::ports::{BONUS_CORE, WRAPPER_STRAPS, strap_instance};
        self.require(State::Mapped)?;
        if !self.prepared.brh {
            return Err(Error::Unsupported);
        }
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
                    let strap = ((core as u32) << 16) | u32::from(index);
                    self.exchange(mailbox::msg::WRITE_STRAP, [strap, value, 0, 0, 0, 0], timer)
                        .await?;
                }
            }
        }
        self.state = State::Mapped;
        Ok(())
    }

    /// Write a strap whose request argument the SoC encodes itself
    /// (Phoenix's instance numbering, [`super::super::phx::strap`]), at the
    /// same point as [`Self::write_strap`].
    pub(in crate::dxio) async fn write_strap_argument(
        &mut self,
        argument: u32,
        value: u32,
        timer: &dyn Timer,
    ) -> Result<(), Error> {
        self.require(State::Mapped)?;
        self.exchange(
            mailbox::msg::WRITE_STRAP,
            [argument, value, 0, 0, 0, 0],
            timer,
        )
        .await?;
        self.state = State::Mapped;
        Ok(())
    }

    /// Send the trained ASKs back unchanged, as openSIL's
    /// `MpioEarlyInitV1` does after training on a SoC without hotplug or
    /// UBM: no UPDATE_LINK.
    pub(in crate::dxio) async fn return_asks(
        mut self,
        timer: &dyn Timer,
    ) -> Result<(A, Mailbox), Error> {
        self.require(State::Trained)?;
        self.send_asks(timer).await?;
        Ok((self.smn, self.mailbox))
    }

    /// Release a cold UBM DFC's own PERST# after the board reset. The
    /// controller is already past CONFIGURE and its PERST callout.
    pub async fn release_ubm_perst(
        &mut self,
        rb: u8,
        wrapper: u8,
        port: u8,
        timer: &dyn Timer,
    ) -> Result<(), Error> {
        self.require(State::Perst)?;
        if !self.prepared.brh || rb >= 8 || wrapper > 1 || port >= 9 {
            return Err(Error::Unsupported);
        }
        let selector =
            0x0200_0000 | (u32::from(rb) << 16) | (u32::from(wrapper) << 8) | u32::from(port);
        self.exchange(mailbox::msg::UBM_PERST, [selector, 0, 0, 0, 0, 0], timer)
            .await?;
        self.state = State::Perst;
        Ok(())
    }

    /// IDs must come from actual trained-result/device-map binding, NOT
    /// from requested devfn or fuse-filtered root ordinals. SATA has no LBID.
    pub async fn update(&mut self, ids: &[Option<u8>], timer: &dyn Timer) -> Result<(), Error> {
        self.require(State::Trained)?;
        if ids.len() != self.prepared.asks.len() {
            return Err(Error::Buffer);
        }
        let mut updated = self.prepared.asks.clone();
        for (ask, id) in updated.iter_mut().zip(ids) {
            if let Some(id) = id {
                if ask.kind() != Some(ask::Kind::Pcie) {
                    return Err(Error::Buffer);
                }
                ask.set_logical_bridge(*id).map_err(Error::Lanes)?;
            }
        }
        self.prepared.asks = updated;
        self.send_asks(timer).await?;
        self.exchange(mailbox::msg::UPDATE_LINK, [0; 6], timer)
            .await?;
        self.state = State::Updated;
        Ok(())
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
