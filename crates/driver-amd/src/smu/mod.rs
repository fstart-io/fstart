// SPDX-License-Identifier: MIT OR Apache-2.0
//! The SMU (MP1): the six-dword mailbox protocol,
//! and the thread release ([`threads`]). The register addresses and the
//! message numbers differ per SMU version; the protocol does not. The
//! versions, by their AGESA names: [`v9`] (AmdNbioSmuV9, Zeppelin and
//! Naples), [`v10`] (AmdNbioSmuV10, Raven/Picasso) and `v11` (Rome, Milan).
//!
//! [`SmuMessages`] is the contract the blocks that talk to the SMU program
//! against; [`Smu`] implements it for one mailbox.
use crate::smn::{Smn, SmnAccess, SmnReg};
use core::future::{Future, poll_fn};
use core::pin::Pin;
use core::task::{Poll, ready};
use embedded_hal::delay::DelayNs;
use fstart_core::services::Timer;
use fstart_pci::ConfigRegionAccess;
use tock_registers::{
    interfaces::{Readable, Writeable},
    register_bitfields,
};

pub mod brh;
pub mod threads;
pub mod v10;
pub mod v11;
pub mod v13;
pub mod v14;
pub mod v9;
register_bitfields![u32,
    pub ThreadConfig [
        /// Cores per complex - 1.
        CORE_COUNT OFFSET(0) NUMBITS(4) [],
        /// Complexes - 1.
        COMPLEX_COUNT OFFSET(4) NUMBITS(4) [],
        NOT_SMT OFFSET(8) NUMBITS(1) [],
        /// Request SMT off; takes effect after a reset.
        DISABLE_SMT OFFSET(9) NUMBITS(1) []
    ]
];
/// ThreadEn, bit complex * 8 + thread of the complex, the thread topology
/// and the core disable mask the SMU reads at a reset (per die).
pub const THREAD_ENABLE: SmnReg = SmnReg::new(0x0005_a818);
pub const THREAD_CONFIG: SmnReg<ThreadConfig::Register> = SmnReg::new(0x0005_a81c);
pub const DOWNCORE: SmnReg = SmnReg::new(0x0005_a860);

/// Argument 0xaa55aa55; also makes the SMU pick up the ThreadEn settings.
pub const TEST: u32 = 0x01;

const POLL_US: u32 = 100;
/// How long a message may take by default.
pub const DEFAULT_TIMEOUT_US: u32 = 10_000_000;
/// A message that takes longer is logged.
const SLOW_MS: u32 = 100;
pub const ARGUMENT_COUNT: usize = 6;
/// Response of a successfully completed message.
pub const OK: u32 = 1;

/// Mailbox responses (names as in Oxide's public `zen/smu.h`).
pub mod response {
    pub const OK: u32 = super::OK;
    /// AGESA reports it as "SMU Assert AccessFlags" and spins.
    pub const BUSY: u32 = 0xfc;
    pub const PREREQ: u32 = 0xfd;
    pub const UNKNOWN_CMD: u32 = 0xfe;
    pub const FAILED: u32 = 0xff;
    /// Fatal firmware rejection (SMU v14): skip argument readback.
    pub const FATAL: u32 = 0xffff_fffc;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    BusyTimeout,
    CompletionTimeout,
    Unavailable,
    Rejected(u32),
}

/// Completed protocol response, NOT a claim that the command succeeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reply {
    pub status: u32,
    pub arguments: [u32; ARGUMENT_COUNT],
}

/// The SMN registers of one SoC's SMU mailbox; the arguments are
/// consecutive registers.
#[derive(Clone, Copy)]
pub struct Mailbox {
    pub message: SmnReg,
    pub response: SmnReg,
    pub arguments: SmnReg,
    /// Wait for the previous message's response before sending (V9, V10).
    /// The V11 response reads zero until the first message completes.
    pub wait_before: bool,
    /// Number of consecutive argument registers (`6` on V9..V13, `4` on V14).
    pub argument_count: usize,
}
impl Reply {
    /// The reply arguments of a message the SMU completed with [`OK`].
    pub fn ok(self) -> Result<[u32; ARGUMENT_COUNT], Error> {
        if self.status != OK {
            return Err(Error::Rejected(self.status));
        }
        Ok(self.arguments)
    }
}

/// What bounds a wait for the mailbox, and what a poll without a response
/// costs: the two ways the one protocol ([`Mailbox::exchange`]) waits.
trait Wait {
    /// A wait begins.
    fn begin(&mut self);
    /// A poll found no response: whether there is time for another.
    fn again(&mut self) -> bool;
    /// How long the wait took, for the log.
    fn took_ms(&mut self) -> u64;
}

/// Counted polls a delay apart, for a caller that holds a delay and no
/// clock: `timeout_us / poll_us` of them (a nominal bound: the accesses
/// take time too). The delay blocks.
struct Polls<F> {
    delay_us: F,
    poll_us: u32,
    limit: u32,
    polls: u32,
}
impl<F: FnMut(u32)> Polls<F> {
    fn new(delay_us: F, timeout_us: u32, poll_us: u32) -> Self {
        let poll_us = poll_us.max(1);
        Self {
            delay_us,
            poll_us,
            limit: timeout_us / poll_us,
            polls: 0,
        }
    }
}
impl<F: FnMut(u32)> Wait for Polls<F> {
    fn begin(&mut self) {
        self.polls = 0;
    }
    fn again(&mut self) -> bool {
        (self.delay_us)(self.poll_us);
        self.polls += 1;
        self.polls < self.limit
    }
    fn took_ms(&mut self) -> u64 {
        u64::from(self.polls) * u64::from(self.poll_us) / 1000
    }
}

/// A deadline on a clock, for a caller that yields between polls.
struct Deadline<'a, T: ?Sized> {
    timer: &'a T,
    timeout_us: u32,
    start: u64,
}
impl<'a, T: Timer + ?Sized> Deadline<'a, T> {
    fn new(timer: &'a T, timeout_us: u32) -> Self {
        Self {
            timer,
            timeout_us,
            start: 0,
        }
    }
    fn elapsed_us(&self) -> u64 {
        self.timer.timestamp_us().wrapping_sub(self.start)
    }
}
impl<T: Timer + ?Sized> Wait for Deadline<'_, T> {
    fn begin(&mut self) {
        self.start = self.timer.timestamp_us();
    }
    fn again(&mut self) -> bool {
        self.elapsed_us() < u64::from(self.timeout_us)
    }
    fn took_ms(&mut self) -> u64 {
        self.elapsed_us() / 1000
    }
}

/// The waits of one message.
#[derive(Clone, Copy)]
enum Exchange {
    New,
    /// For the previous message's response ([`Mailbox::wait_before`]).
    Previous,
    /// For this message's response.
    Response,
}

impl Mailbox {
    pub const fn argument(&self, i: usize) -> SmnReg {
        self.arguments.offset(4 * i as u32)
    }

    /// The nonzero response, if there is one within `wait`; `timeout` if
    /// not. The response is read once more after the time is up, so that
    /// one that arrived right at the end is not reported as a timeout.
    fn poll_response(
        &self,
        smn: &impl SmnAccess,
        wait: &mut impl Wait,
        timeout: Error,
    ) -> Poll<Result<u32, Error>> {
        // All-ones is an unavailable aperture, never previous readiness or
        // a completed nonstandard response. Native common timeout is zero.
        let response = || match smn.reg(self.response).get() {
            u32::MAX => Some(Err(Error::Unavailable)),
            0 => None,
            response => Some(Ok(response)),
        };
        if let Some(response) = response() {
            return Poll::Ready(response);
        }
        if wait.again() {
            return Poll::Pending;
        }
        Poll::Ready(response().unwrap_or(Err(timeout)))
    }

    /// One message: the only implementation of the protocol, behind the
    /// blocking requests and the futures alike. Previous nonzero responses,
    /// except all-ones, count as readiness. Clear the response BEFORE the
    /// arguments, submit the command LAST ([`Self::post`]). Each of its
    /// waits is bounded by `wait`.
    ///
    /// A [`poll_fn`] state machine and no `async fn`: SMM handlers send
    /// messages and link no panic (`fstart_core::task`).
    fn exchange<'a>(
        &'a self,
        smn: &'a impl SmnAccess,
        message: u32,
        arguments: [u32; ARGUMENT_COUNT],
        mut wait: impl Wait + Unpin + 'a,
    ) -> impl Future<Output = Result<Reply, Error>> + Unpin + 'a {
        let mut exchange = Exchange::New;
        poll_fn(move |_| {
            loop {
                match exchange {
                    Exchange::New => {
                        wait.begin();
                        exchange = if self.wait_before {
                            Exchange::Previous
                        } else {
                            self.post(smn, message, arguments);
                            Exchange::Response
                        };
                    }
                    Exchange::Previous => {
                        ready!(self.poll_response(smn, &mut wait, Error::BusyTimeout)?);
                        self.post(smn, message, arguments);
                        wait.begin();
                        exchange = Exchange::Response;
                    }
                    Exchange::Response => {
                        let status =
                            ready!(self.poll_response(smn, &mut wait, Error::CompletionTimeout)?);
                        let took_ms = wait.took_ms();
                        if took_ms > u64::from(SLOW_MS) {
                            fstart_log::info!("smu: message {:#x} took {} ms", message, took_ms);
                        }
                        let count = self.argument_count.min(ARGUMENT_COUNT);
                        let arguments = if status == response::FATAL {
                            [0; ARGUMENT_COUNT]
                        } else {
                            core::array::from_fn(|i| {
                                if i < count {
                                    smn.reg(self.argument(i)).get()
                                } else {
                                    0
                                }
                            })
                        };
                        return Poll::Ready(Ok(Reply { status, arguments }));
                    }
                }
            }
        })
    }

    /// One message, blocking. Returns the raw completed response without
    /// declaring a nonstandard status successful. Each wait is bounded by
    /// [`DEFAULT_TIMEOUT_US`] of polls a delay apart.
    pub fn request_raw(
        &self,
        smn: &impl SmnAccess,
        message: u32,
        arguments: [u32; ARGUMENT_COUNT],
        delay: &mut impl DelayNs,
    ) -> Result<Reply, Error> {
        let wait = Polls::new(|us| delay.delay_us(us), DEFAULT_TIMEOUT_US, POLL_US);
        fstart_core::task::block_on(self.exchange(smn, message, arguments, wait))
    }

    /// [`Self::request_raw`] as a future that yields between polls, each
    /// wait bounded by `timeout_us` on `timer`.
    pub fn request_raw_within_async<'a>(
        &'a self,
        smn: &'a impl SmnAccess,
        message: u32,
        arguments: [u32; ARGUMENT_COUNT],
        timer: &'a (impl Timer + ?Sized),
        timeout_us: u32,
    ) -> impl Future<Output = Result<Reply, Error>> + Unpin + 'a {
        self.exchange(smn, message, arguments, Deadline::new(timer, timeout_us))
    }

    /// Submit `message` without waiting for the mailbox or the response:
    /// for a message the SMU never answers because it powers the system
    /// down (Sx entry). Inlined: SMM handlers can't take a constant
    /// mailbox's address.
    #[inline(always)]
    pub fn post(&self, smn: &impl SmnAccess, message: u32, arguments: [u32; ARGUMENT_COUNT]) {
        // The registers by value, not through `self`.
        let (response, first, command, count) = (
            self.response,
            self.arguments,
            self.message,
            self.argument_count.min(ARGUMENT_COUNT),
        );
        smn.reg(response).set(0);
        for (i, &value) in arguments[..count].iter().enumerate() {
            smn.reg(first.offset(4 * i as u32)).set(value);
        }
        smn.reg(command).set(message);
    }

    /// One message the SMU has to complete with [`OK`], blocking.
    pub fn request(
        &self,
        smn: &impl SmnAccess,
        message: u32,
        arguments: [u32; ARGUMENT_COUNT],
        delay: &mut impl DelayNs,
    ) -> Result<[u32; ARGUMENT_COUNT], Error> {
        self.request_raw(smn, message, arguments, delay)?.ok()
    }

    /// [`TEST`].
    pub fn test(&self, smn: &impl SmnAccess, delay: &mut impl DelayNs) -> Result<(), Error> {
        self.request(smn, TEST, [0xaa55_aa55, 0, 0, 0, 0, 0], delay)
            .map(drop)
    }

    /// [`TEST`] as a future that yields between polls.
    pub async fn test_async(
        &self,
        smn: &impl SmnAccess,
        timer: &(impl Timer + ?Sized),
    ) -> Result<(), Error> {
        let arguments = [0xaa55_aa55, 0, 0, 0, 0, 0];
        self.request_raw_within_async(smn, TEST, arguments, timer, DEFAULT_TIMEOUT_US)
            .await?
            .ok()
            .map(drop)
    }
}

/// The SMU's CPPC answer (`CppcGetInfo`: v11 message 0x17, v14 0x39,
/// the same encoding; [`v11::cppc_info`], [`v14::msg::cppc_info`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CppcInfo {
    /// Answer bits 1:0.
    pub revision: u8,
    /// Answer bits 31:2: bit `k` = `_CPC` register `k` is implemented.
    pub supported: u32,
}

impl CppcInfo {
    pub const fn from_answer(answer: u32) -> Self {
        Self {
            revision: (answer & 3) as u8,
            supported: answer >> 2,
        }
    }

    /// CPPC is on (answer bit 16 = `_CPC` CPPCEnable). AmdAcpiDxe also
    /// needs revision 2 or later before it builds `_CPC`.
    pub const fn enabled(&self) -> bool {
        self.supported & 1 << 14 != 0 && self.revision > 1
    }

    pub const fn implements(&self, register: u8) -> bool {
        self.supported & 1 << register != 0
    }
}

/// Sends SMU messages to one SMU instance (a die on Naples, Zeppelin and
/// Picasso, an IOD on Rome and Milan, a socket on Genoa and Siena).
pub trait SmuMessages {
    /// Send message `id` with `args`; on success `args` holds the response
    /// arguments. The future yields while the SMU works, so that a caller
    /// can overlap the long messages (DXIO link training) with other work.
    fn send_async<'a>(
        &'a self,
        id: u32,
        args: &'a mut [u32; ARGUMENT_COUNT],
    ) -> impl Future<Output = Result<(), Error>> + 'a;

    /// [`Self::send_async`] for a caller with nothing to overlap, and for
    /// SMM. Not inside a future: it blocks (`fstart_core::task`).
    fn send(&self, id: u32, args: &mut [u32; ARGUMENT_COUNT]) -> Result<(), Error> {
        fstart_core::task::block_on(self.send_async(id, args))
    }
}

/// Send `id` with `arg0` (other arguments zero); returns response arg 0.
pub fn send1<M: SmuMessages + ?Sized>(smu: &M, id: u32, arg0: u32) -> Result<u32, Error> {
    let mut args = [arg0, 0, 0, 0, 0, 0];
    smu.send(id, &mut args)?;
    Ok(args[0])
}

/// [`send1`] as a future.
pub async fn send1_async<M: SmuMessages + ?Sized>(
    smu: &M,
    id: u32,
    arg0: u32,
) -> Result<u32, Error> {
    let mut args = [arg0, 0, 0, 0, 0, 0];
    smu.send_async(id, &mut args).await?;
    Ok(args[0])
}

/// Send `id` with a 64-bit address as `(lo, hi)` in args 0/1 (V11 DRAM
/// address messages).
pub fn send_addr<M: SmuMessages + ?Sized>(smu: &M, id: u32, addr: u64) -> Result<(), Error> {
    let mut args = [addr as u32, (addr >> 32) as u32, 0, 0, 0, 0];
    smu.send(id, &mut args)
}

/// [`send_addr`] as a future.
pub async fn send_addr_async<M: SmuMessages + ?Sized>(
    smu: &M,
    id: u32,
    addr: u64,
) -> Result<(), Error> {
    let mut args = [addr as u32, (addr >> 32) as u32, 0, 0, 0, 0];
    smu.send_async(id, &mut args).await
}

/// One SMU's mailbox, reached through `smn`.
pub struct Smu<P, D> {
    smn: Smn<P>,
    mailbox: Mailbox,
    timer: D,
    timeout_us: u32,
    /// Message IDs at or above this are rejected without being sent
    /// (AGESA's V11 service range check: Rome < 0x3E, Milan < 0x4A).
    id_limit: u32,
}
impl<P: ConfigRegionAccess, D: Timer> Smu<P, D> {
    /// `smn` reaches the SMU: the die's root bus (Naples, Zeppelin,
    /// Picasso) or any root bus of the socket (Rome, Milan, Genoa, Siena).
    /// Nothing else sends messages while this value is used.
    pub fn new(smn: Smn<P>, mailbox: Mailbox, timer: D, id_limit: u32) -> Self {
        Self {
            smn,
            mailbox,
            timer,
            timeout_us: DEFAULT_TIMEOUT_US,
            id_limit,
        }
    }
    /// Replace the bound of each wait.
    pub fn with_timeout_us(self, timeout_us: u32) -> Self {
        Self { timeout_us, ..self }
    }
    pub fn smn(&self) -> &Smn<P> {
        &self.smn
    }
}
impl<P: ConfigRegionAccess, D: Timer> SmuMessages for Smu<P, D> {
    /// No `async fn`: the SMM handlers send through this, and link no panic
    /// (`fstart_core::task`).
    fn send_async<'a>(
        &'a self,
        id: u32,
        args: &'a mut [u32; ARGUMENT_COUNT],
    ) -> impl Future<Output = Result<(), Error>> + 'a {
        // An ID past the limit is not sent at all.
        let mut exchange = (id < self.id_limit).then(|| {
            self.mailbox.request_raw_within_async(
                &self.smn,
                id,
                *args,
                &self.timer,
                self.timeout_us,
            )
        });
        poll_fn(move |cx| {
            let Some(exchange) = exchange.as_mut() else {
                fstart_log::error!(
                    "smu: message {:#x} exceeds ID limit {:#x}",
                    id,
                    self.id_limit
                );
                return Poll::Ready(Err(Error::Rejected(response::UNKNOWN_CMD)));
            };
            let reply = ready!(Pin::new(exchange).poll(cx)).and_then(Reply::ok);
            Poll::Ready(match reply {
                Ok(arguments) => {
                    *args = arguments;
                    Ok(())
                }
                Err(error) => {
                    match error {
                        Error::BusyTimeout => {
                            fstart_log::error!("smu: timed out before message {:#x}", id)
                        }
                        Error::CompletionTimeout => {
                            fstart_log::error!("smu: message {:#x} timed out", id)
                        }
                        Error::Unavailable => {
                            fstart_log::error!("smu: message {:#x} mailbox unavailable", id)
                        }
                        Error::Rejected(code) => {
                            fstart_log::error!("smu: message {:#x} response {:#x}", id, code)
                        }
                    }
                    Err(error)
                }
            })
        })
    }
}

#[cfg(test)]
pub(crate) mod model {
    //! An SMU behind the SMN model: answers every message with a fixed
    //! response and records `(id, args)`.

    extern crate std;
    use fstart_pci::{ConfigRegionAccess, PciAddress};
    use std::vec::Vec;

    use super::{Mailbox, Smu};
    use crate::smn::model::Model;
    use crate::smn::{SMN_DATA, Smn};

    /// A clock that advances 100 ms per read: a model that never answers
    /// reaches a wait's timeout in a few polls.
    #[derive(Default)]
    pub struct FastTimer(core::sync::atomic::AtomicU64);

    impl fstart_core::services::Timer for FastTimer {
        fn delay_us(&self, us: u64) {
            self.0.fetch_add(us, core::sync::atomic::Ordering::Relaxed);
        }

        fn timestamp_us(&self) -> u64 {
            self.0
                .fetch_add(100_000, core::sync::atomic::Ordering::Relaxed)
        }
    }

    /// Messages received: `(id, args)`.
    pub type Sent = std::rc::Rc<std::cell::RefCell<Vec<(u32, [u32; 6])>>>;

    #[derive(Clone)]
    pub struct SmuModel {
        pub smn: Model,
        pub regs: Mailbox,
        /// Response written when a message arrives (0 = never answer).
        pub reply: u32,
        /// Added to arg 0 in the reply (0 = arguments unchanged).
        pub echo: u32,
        pub sent: Sent,
    }

    impl SmuModel {
        pub fn new(regs: Mailbox, reply: u32) -> Self {
            let smn = Model::default();
            // A previous message completed (V9 pre-wait).
            smn.0
                .borrow_mut()
                .smn
                .insert((0, regs.response.address()), 1);
            Self {
                smn,
                regs,
                reply,
                echo: 0,
                sent: Default::default(),
            }
        }

        pub fn ids(&self) -> Vec<u32> {
            self.sent.borrow().iter().map(|s| s.0).collect()
        }
    }

    impl ConfigRegionAccess for SmuModel {
        unsafe fn read(&self, a: PciAddress, offset: u16) -> u32 {
            // SAFETY: model.
            unsafe { self.smn.read(a, offset) }
        }

        unsafe fn write(&self, a: PciAddress, offset: u16, value: u32) {
            // SAFETY: model.
            unsafe { self.smn.write(a, offset, value) };
            let mut s = self.smn.0.borrow_mut();
            let index = s.index.get(&a.bus()).copied().unwrap_or(0);
            if offset == SMN_DATA && index == self.regs.message.address() && self.reply != 0 {
                let args = core::array::from_fn(|i| {
                    s.smn
                        .get(&(a.bus(), self.regs.argument(i).address()))
                        .copied()
                        .unwrap_or(0)
                });
                self.sent.borrow_mut().push((value, args));
                s.smn
                    .insert((a.bus(), self.regs.response.address()), self.reply);
                s.smn.insert(
                    (a.bus(), self.regs.arguments.address()),
                    args[0].wrapping_add(self.echo),
                );
            }
        }
    }

    impl SmuModel {
        /// An [`Smu`] on this model.
        pub fn smu(&self, id_limit: u32) -> Smu<Self, FastTimer> {
            // SAFETY: a host model.
            let smn = unsafe { Smn::new(self.clone()) };
            Smu::new(smn, self.regs, FastTimer::default(), id_limit)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::model::SmuModel;
    use super::*;

    const MAILBOX: Mailbox = Mailbox {
        message: SmnReg::new(0x03b1_0530),
        response: SmnReg::new(0x03b1_057c),
        arguments: SmnReg::new(0x03b1_09c4),
        wait_before: false,
        argument_count: ARGUMENT_COUNT,
    };

    #[test]
    fn round_trip() {
        let m = SmuModel {
            echo: 1,
            ..SmuModel::new(MAILBOX, response::OK)
        };
        let mut args = [5, 6, 0, 0, 0, 0];
        m.smu(0x4a).send(0x34, &mut args).unwrap();
        assert_eq!(m.sent.borrow()[0], (0x34, [5, 6, 0, 0, 0, 0]));
        assert_eq!(args[..2], [6, 6]);
    }

    #[test]
    fn errors() {
        let busy = SmuModel::new(MAILBOX, response::BUSY);
        assert_eq!(
            busy.smu(0x4a).send(3, &mut [0; 6]),
            Err(Error::Rejected(response::BUSY))
        );
        let dead = SmuModel::new(MAILBOX, 0);
        assert_eq!(
            dead.smu(0x4a).send(3, &mut [0; 6]),
            Err(Error::CompletionTimeout)
        );
        let ok = SmuModel::new(MAILBOX, response::OK);
        assert_eq!(
            ok.smu(0x4a).send(0x4a, &mut [0; 6]),
            Err(Error::Rejected(response::UNKNOWN_CMD))
        );
        assert!(ok.sent.borrow().is_empty());
    }
}
