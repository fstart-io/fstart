//! The KCS state machine of IPMI 2.0 section 9, polled.
//!
//! One implementation serves the callers that overlap a request with other
//! work ([`Kcs::request_async`]) and those that block, SMM among them
//! ([`Kcs::request`]). SMM links no panic, so it is no `async fn` but a
//! [`poll_fn`] state machine (`fstart_core::task`): `Transfer` and
//! `ErrorExit` name the waits of the specification's flow charts, and
//! `poll_transfer` and `poll_error_exit` are those charts.
use crate::Error;
use core::future::{Future, poll_fn};
use core::task::{Poll, ready};
use fstart_core::pio::PioRegister;
use fstart_core::services::Timer;
use fstart_core::task;
use tock_registers::{
    LocalRegisterCopy,
    interfaces::{Readable, Writeable},
    register_bitfields,
};

register_bitfields![u8,
    /// The status register; commands are written to the same port.
    pub Status [
        OBF OFFSET(0) NUMBITS(1) [],
        IBF OFFSET(1) NUMBITS(1) [],
        STATE OFFSET(6) NUMBITS(2) [
            Idle = 0,
            Read = 1,
            Write = 2,
            Error = 3
        ]
    ]
];

/// The default KCS data port (IPMI 2.0 appendix C1); status/command at
/// `+ DEFAULT_SPACING`.
pub const DEFAULT_PORT: u16 = 0xca2;
pub const DEFAULT_SPACING: u16 = 1;

/// The default interface as ACPI describes it (`IPI0001` and SPMI), for a
/// BMC implementing IPMI 2.0.
#[cfg(feature = "acpi")]
pub const DEFAULT_ACPI: fstart_acpi::devices::IpmiKcsAcpi = fstart_acpi::devices::IpmiKcsAcpi {
    port: DEFAULT_PORT,
    spacing: DEFAULT_SPACING as u8,
    uid: 0,
    spec_revision: crate::SPEC_REVISION_2_0,
};

const GET_STATUS_ABORT: u8 = 0x60;
const START_WRITE: u8 = 0x61;
const END_WRITE: u8 = 0x62;
const READ_BYTE: u8 = 0x68;

/// The time one poll of a budget stands for ([`Kcs::with_poll_budget`]).
const POLL_US: u64 = 10;
/// Transaction-wide budget: 5 s.
const TIMEOUT_POLLS: u32 = 500_000;
/// Error exits [`Kcs::abort`] tries before the interface counts as stuck.
const ABORT_ATTEMPTS: u32 = 2;
/// The share of a request's budget kept for its abort: a quarter. A failed
/// request's error exits have at least that, whatever the request used, and
/// never more than the budget leaves.
const ABORT_SHARE: u32 = 4;

/// A KCS interface: its data register and its status/command register.
pub struct Kcs<D, P = PioRegister<u8>, S = PioRegister<u8, Status::Register>> {
    data: P,
    status: S,
    delay: D,
    poll_budget: u32,
    /// The request took WRITE_START: the interface is this caller's to
    /// abort.
    started: bool,
}

impl<D> Kcs<D> {
    /// The data port at `base`, status/command `spacing` ports above.
    ///
    /// # Safety
    /// The ports are decoded to the BMC's KCS interface and nothing else
    /// uses it meanwhile.
    pub unsafe fn new(base: u16, spacing: u16, delay: D) -> Self {
        Self::with_registers(
            PioRegister::new(base),
            PioRegister::new(base + spacing),
            delay,
        )
    }
}

impl<D, P, S> Kcs<D, P, S>
where
    P: Readable<T = u8> + Writeable<T = u8>,
    S: Readable<T = u8, R = Status::Register> + Writeable<T = u8, R = Status::Register>,
{
    /// The interface behind `data` and `status`.
    pub fn with_registers(data: P, status: S, delay: D) -> Self {
        Self {
            data,
            status,
            delay,
            poll_budget: TIMEOUT_POLLS,
            started: false,
        }
    }

    /// Bound the *whole* request, including an endlessly streaming response
    /// and the abort of a failed one, to `polls` × 10 us: one deadline for
    /// both, of which the abort keeps a share ([`ABORT_SHARE`]). Intended
    /// for latency-sensitive callers such as SMM, not a fresh timeout for
    /// every byte.
    ///
    /// The budget is time on the interface's timer, not a count of status
    /// reads: a request that yields between them ([`Self::request_async`])
    /// spends it while the tasks joined with it run.
    pub fn with_poll_budget(mut self, polls: u32) -> Self {
        self.poll_budget = polls;
        self
    }

    /// Check that no transaction is in progress (idle state, both buffers
    /// empty), returning the sampled status byte otherwise.
    pub fn idle_or_status(&self) -> Result<(), u8> {
        let status = self.status.extract();
        if status.matches_all(Status::STATE::Idle)
            && !status.is_set(Status::IBF)
            && !status.is_set(Status::OBF)
        {
            Ok(())
        } else {
            Err(status.get())
        }
    }

    /// No transaction is in progress: idle state, both buffers empty. A
    /// caller that interrupts the interface's owner (SMM) must not start
    /// one otherwise.
    pub fn idle(&self) -> bool {
        self.idle_or_status().is_ok()
    }

    /// Drop a stale output byte.
    fn clear_output(&self) {
        if self.status.is_set(Status::OBF) {
            self.data.get();
        }
    }

    fn expect_write_state(&self) -> Result<(), Error> {
        let status = self.status.extract();
        if status.is_set(Status::OBF) && !status.matches_all(Status::STATE::Write) {
            return Err(Error::State(status.get()));
        }
        self.clear_output();
        Ok(())
    }

    fn expect_state(
        &self,
        state: tock_registers::fields::FieldValue<u8, Status::Register>,
    ) -> Result<(), Error> {
        let status = self.status.extract();
        if !status.matches_all(state) {
            return Err(Error::State(status.get()));
        }
        Ok(())
    }
}

/// When a transaction's time is up.
#[derive(Clone, Copy)]
struct Deadline {
    start: u64,
    budget_us: u64,
}

/// The waits of a request's write and read phases (IPMI 2.0 figures 9-6
/// and 9-7), each named for what follows it. All wait for the BMC to take
/// what was written (IBF clear) but [`Self::Byte`], which waits for a byte
/// of the response (OBF set).
#[derive(Clone, Copy)]
enum Transfer {
    /// WRITE_START.
    Start,
    /// The first byte: the NetFn.
    NetFn,
    /// The next byte before END_WRITE, or END_WRITE after the last of them.
    Write,
    /// WRITE_END.
    End,
    /// The BMC took WRITE_END.
    Ended,
    /// The last byte of the request, which starts the read phase.
    Last,
    /// The state: idle ends the response, read has another byte.
    Read,
    /// A byte of the response, answered with READ.
    Byte,
}

/// The waits of the error exit (IPMI 2.0 §9.15, figure 9-10), each named
/// for what follows it. [`Self::Code`] and [`Self::Dummy`] wait for a byte
/// (OBF set), the others for the BMC to take what was written (IBF clear).
#[derive(Clone, Copy)]
enum ErrorExit {
    /// GET_STATUS/ABORT.
    Abort,
    /// The zero byte.
    Zero,
    /// The read state.
    Read,
    /// The BMC's status code, answered with READ.
    Code,
    /// The idle state.
    Idle { code: u8 },
    /// The closing dummy byte.
    Dummy { code: u8 },
}

/// The error exits of an abort ([`ABORT_ATTEMPTS`] at most).
#[derive(Clone, Copy)]
struct Abort {
    exit: ErrorExit,
    failed: u32,
}

impl Abort {
    const fn new() -> Self {
        Self {
            exit: ErrorExit::Abort,
            failed: 0,
        }
    }
}

/// A request in progress: what [`Kcs::poll_request`] keeps between polls.
struct Request<'a, I> {
    netfn: u8,
    /// The bytes after the NetFn and before END_WRITE.
    body: I,
    /// The byte after END_WRITE.
    last: u8,
    transfer: Transfer,
    /// The response; taken when the request is done.
    buffer: Option<&'a mut [u8]>,
    length: usize,
    /// Set by the first poll: the budget starts when the request does.
    start: Option<u64>,
    /// The error the transfer failed with, and the abort it is in.
    failed: Option<(Error, Abort)>,
}

impl<D, P, S> Kcs<D, P, S>
where
    D: Timer,
    P: Readable<T = u8> + Writeable<T = u8>,
    S: Readable<T = u8, R = Status::Register> + Writeable<T = u8, R = Status::Register>,
{
    fn budget_us(&self) -> u64 {
        u64::from(self.poll_budget) * POLL_US
    }

    /// The deadline first, then `done`: every wait spends the transaction's
    /// budget, also one whose condition holds at once, so that a BMC which
    /// answers every wait but never ends its response is bounded too.
    fn poll_status(
        &self,
        deadline: Deadline,
        done: impl Fn(LocalRegisterCopy<u8, Status::Register>) -> bool,
    ) -> Poll<Result<(), Error>> {
        if self.delay.timestamp_us().wrapping_sub(deadline.start) >= deadline.budget_us {
            return Poll::Ready(Err(Error::Timeout));
        }
        if done(self.status.extract()) {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }

    /// The BMC took what was written.
    fn poll_input_empty(&self, deadline: Deadline) -> Poll<Result<(), Error>> {
        self.poll_status(deadline, |status| !status.is_set(Status::IBF))
    }

    /// The BMC has a byte to read.
    fn poll_output_full(&self, deadline: Deadline) -> Poll<Result<(), Error>> {
        self.poll_status(deadline, |status| status.is_set(Status::OBF))
    }

    /// The write and read phases of `request` as far as the BMC lets them
    /// go; returns the length of the response in its buffer. Bytes beyond
    /// the buffer are read and dropped.
    ///
    /// The read phase waits until the BMC took the previous READ (IBF
    /// clear) before it reads the state (figure 9-7): read too early, the
    /// state is still READ after the last byte, the BMC's closing dummy
    /// byte is taken for data and a READ in the idle state leaves the
    /// interface in its error state.
    fn poll_transfer(
        &mut self,
        request: &mut Request<'_, impl Iterator<Item = u8>>,
        deadline: Deadline,
    ) -> Poll<Result<usize, Error>> {
        loop {
            match request.transfer {
                Transfer::Start => {
                    ready!(self.poll_input_empty(deadline)?);
                    self.clear_output();
                    self.status.set(START_WRITE);
                    self.started = true;
                    request.transfer = Transfer::NetFn;
                }
                Transfer::NetFn => {
                    ready!(self.poll_input_empty(deadline)?);
                    self.clear_output();
                    self.data.set(request.netfn << 2);
                    request.transfer = Transfer::Write;
                }
                Transfer::Write => {
                    ready!(self.poll_input_empty(deadline)?);
                    self.expect_write_state()?;
                    match request.body.next() {
                        Some(byte) => self.data.set(byte),
                        None => request.transfer = Transfer::End,
                    }
                }
                Transfer::End => {
                    ready!(self.poll_input_empty(deadline)?);
                    self.clear_output();
                    self.status.set(END_WRITE);
                    request.transfer = Transfer::Ended;
                }
                Transfer::Ended => {
                    ready!(self.poll_input_empty(deadline)?);
                    self.clear_output();
                    request.transfer = Transfer::Last;
                }
                Transfer::Last => {
                    ready!(self.poll_input_empty(deadline)?);
                    self.expect_write_state()?;
                    self.data.set(request.last);
                    request.transfer = Transfer::Read;
                }
                Transfer::Read => {
                    ready!(self.poll_input_empty(deadline)?);
                    let status = self.status.extract();
                    match status.read_as_enum(Status::STATE) {
                        Some(Status::STATE::Value::Idle) => {
                            // The dummy byte the BMC closes the transfer with.
                            self.clear_output();
                            return Poll::Ready(Ok(request.length));
                        }
                        Some(Status::STATE::Value::Read) => request.transfer = Transfer::Byte,
                        _ => return Poll::Ready(Err(Error::State(status.get()))),
                    }
                }
                Transfer::Byte => {
                    ready!(self.poll_output_full(deadline)?);
                    let byte = self.data.get();
                    if let Some(buffer) = request.buffer.as_deref_mut()
                        && let Some(slot) = buffer.get_mut(request.length)
                    {
                        *slot = byte;
                        request.length += 1;
                    }
                    self.data.set(READ_BYTE);
                    request.transfer = Transfer::Read;
                }
            }
        }
    }

    /// One error exit as far as the BMC lets it go: GET_STATUS/ABORT, a
    /// zero byte, the BMC's status code read in the read state, READ, the
    /// closing dummy byte in the idle state. Returns the status code.
    fn poll_error_exit(&self, exit: &mut ErrorExit, deadline: Deadline) -> Poll<Result<u8, Error>> {
        loop {
            match *exit {
                ErrorExit::Abort => {
                    ready!(self.poll_input_empty(deadline)?);
                    self.status.set(GET_STATUS_ABORT);
                    *exit = ErrorExit::Zero;
                }
                ErrorExit::Zero => {
                    ready!(self.poll_input_empty(deadline)?);
                    self.clear_output();
                    self.data.set(0);
                    *exit = ErrorExit::Read;
                }
                ErrorExit::Read => {
                    ready!(self.poll_input_empty(deadline)?);
                    self.expect_state(Status::STATE::Read)?;
                    *exit = ErrorExit::Code;
                }
                ErrorExit::Code => {
                    ready!(self.poll_output_full(deadline)?);
                    let code = self.data.get();
                    self.data.set(READ_BYTE);
                    *exit = ErrorExit::Idle { code };
                }
                ErrorExit::Idle { code } => {
                    ready!(self.poll_input_empty(deadline)?);
                    self.expect_state(Status::STATE::Idle)?;
                    *exit = ErrorExit::Dummy { code };
                }
                ErrorExit::Dummy { code } => {
                    ready!(self.poll_output_full(deadline)?);
                    self.data.get();
                    return Poll::Ready(Ok(code));
                }
            }
        }
    }

    /// [`Self::abort`] within `deadline`: error exits until one leaves the
    /// interface idle.
    fn poll_abort(&self, abort: &mut Abort, deadline: Deadline) -> Poll<Result<u8, Error>> {
        loop {
            match ready!(self.poll_error_exit(&mut abort.exit, deadline)) {
                Ok(code) if self.idle() => return Poll::Ready(Ok(code)),
                Ok(_) | Err(_) => {
                    abort.failed += 1;
                    if abort.failed >= ABORT_ATTEMPTS {
                        return Poll::Ready(Err(Error::Stuck));
                    }
                    abort.exit = ErrorExit::Abort;
                }
            }
        }
    }

    /// Bring the interface back to idle after a failed transaction of this
    /// caller's: the KCS error exit, at most [`ABORT_ATTEMPTS`] of them
    /// within the poll budget together, then the idle state verified
    /// ([`Self::idle`]). Returns the BMC's status code; [`Error::Stuck`]
    /// if the interface is not idle after them, and a caller that shares it
    /// with the OS must stop using it.
    pub fn abort(&mut self) -> Result<u8, Error> {
        let deadline = Deadline {
            start: self.delay.timestamp_us(),
            budget_us: self.budget_us(),
        };
        let mut abort = Abort::new();
        task::block_on(poll_fn(|_| self.poll_abort(&mut abort, deadline)))
    }

    /// `request` as far as the BMC lets it go: its transfer within the
    /// budget less the abort's share, and the abort of a transfer that
    /// failed once it started within what the budget leaves.
    fn poll_request<'a>(
        &mut self,
        request: &mut Request<'a, impl Iterator<Item = u8>>,
    ) -> Poll<Result<&'a [u8], Error>> {
        let start = *request.start.get_or_insert_with(|| {
            self.started = false;
            self.delay.timestamp_us()
        });
        let budget_us = self.budget_us();
        let reserve_us = budget_us.div_ceil(u64::from(ABORT_SHARE));
        loop {
            if let Some((error, abort)) = &mut request.failed {
                let deadline = Deadline { start, budget_us };
                return Poll::Ready(ready!(self.poll_abort(abort, deadline)).and(Err(*error)));
            }
            let deadline = Deadline {
                start,
                budget_us: budget_us - reserve_us,
            };
            match ready!(self.poll_transfer(request, deadline)) {
                Ok(length) => {
                    let response = request.buffer.take().and_then(|buffer| {
                        let buffer: &'a [u8] = buffer;
                        buffer.get(..length)
                    });
                    return Poll::Ready(match response {
                        Some([_, _, 0, data @ ..]) => Ok(data),
                        Some([_, _, code, ..]) => Err(Error::Completion(*code)),
                        _ => Err(Error::Short),
                    });
                }
                // The interface is this caller's once it took WRITE_START.
                Err(error) if !self.started => return Poll::Ready(Err(error)),
                Err(error) => request.failed = Some((error, Abort::new())),
            }
        }
    }

    /// One request; resolves to the response data after the NetFn, command
    /// and completion code bytes. `buffer` holds the whole response.
    ///
    /// A transaction that fails once it started (a timeout or a state
    /// error while writing the request, reading the response or taking its
    /// closing byte) is aborted ([`Self::abort`]): the interface is idle
    /// again, or the error is [`Error::Stuck`]. One that could not start
    /// (the interface busy before WRITE_START was written) is not touched.
    /// Request and abort share one poll budget ([`Self::with_poll_budget`]):
    /// the request has all but the abort's share, the abort what is left.
    ///
    /// The request yields while the BMC is busy. Dropped before it is
    /// done, it leaves its transaction open: [`Self::abort`] closes it.
    pub fn request_async<'a, 'b>(
        &'b mut self,
        netfn: u8,
        command: u8,
        request: &'b [u8],
        buffer: &'a mut [u8],
    ) -> impl Future<Output = Result<&'a [u8], Error>> + use<'a, 'b, D, P, S> {
        // The command byte and the request; the last byte follows END_WRITE.
        let (&last, body) = request
            .split_last()
            .map_or((&command, &[][..]), |(last, rest)| (last, rest));
        let command = (!request.is_empty()).then_some(command);
        let mut request = Request {
            netfn,
            body: command.into_iter().chain(body.iter().copied()),
            last,
            transfer: Transfer::Start,
            buffer: Some(buffer),
            length: 0,
            start: None,
            failed: None,
        };
        poll_fn(move |_| self.poll_request(&mut request))
    }

    /// [`Self::request_async`] for a caller with nothing to overlap, and
    /// for SMM.
    pub fn request<'a>(
        &mut self,
        netfn: u8,
        command: u8,
        request: &[u8],
        buffer: &'a mut [u8],
    ) -> Result<&'a [u8], Error> {
        task::block_on(self.request_async(netfn, command, request, buffer))
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use core::cell::RefCell;
    use std::{collections::VecDeque, vec, vec::Vec};

    /// A BMC: collects the request, then answers with `response`.
    #[derive(Default)]
    struct Bmc {
        state: u8,
        request: Vec<u8>,
        last: bool,
        response: VecDeque<u8>,
        answer: Vec<u8>,
        output: Option<u8>,
        busy: bool,
        /// A READ the BMC has not taken yet: IBF is set until the next
        /// status read, which takes it (the next byte, or the end: idle
        /// and a dummy byte).
        pending_read: bool,
        /// (command port, value) of every write, in order.
        writes: Vec<(bool, u8)>,
        /// Failures: the error state after this many request bytes (the
        /// write phase), no byte after the first READ (the read phase),
        /// the error state instead of idle at the end (the closing byte).
        fail_after: Option<usize>,
        stall_read: bool,
        end_in_error: bool,
        /// GET_STATUS/ABORT is ignored: the interface stays where it is.
        deaf: bool,
        /// The error exit's phase: 1 after GET_STATUS/ABORT.
        aborting: u8,
    }
    const IDLE: u8 = 0;
    const READ: u8 = 1;
    const WRITE: u8 = 2;
    const ERROR: u8 = 3;

    struct Data<'a>(&'a RefCell<Bmc>);
    struct Command<'a>(&'a RefCell<Bmc>);
    impl Readable for Data<'_> {
        type T = u8;
        type R = ();
        fn get(&self) -> u8 {
            self.0.borrow_mut().output.take().unwrap_or(0)
        }
    }
    impl Writeable for Data<'_> {
        type T = u8;
        type R = ();
        fn set(&self, value: u8) {
            let mut bmc = self.0.borrow_mut();
            bmc.writes.push((false, value));
            if bmc.aborting == 1 && bmc.state == WRITE {
                // The error exit's zero byte: the status code to read.
                assert_eq!(value, 0);
                bmc.aborting = 0;
                bmc.state = READ;
                bmc.response.clear();
                bmc.output = Some(0x83);
                return;
            }
            if bmc.state == WRITE {
                if bmc.fail_after == Some(bmc.request.len()) {
                    bmc.state = ERROR;
                    bmc.output = Some(0xff);
                    return;
                }
                bmc.request.push(value);
                if bmc.last {
                    bmc.last = false;
                    bmc.state = READ;
                    bmc.response = bmc.answer.iter().copied().collect();
                    bmc.output = bmc.response.pop_front();
                }
            } else if value == READ_BYTE {
                if bmc.state == READ {
                    bmc.pending_read = true;
                } else {
                    bmc.state = ERROR;
                }
            }
        }
    }
    impl Readable for Command<'_> {
        type T = u8;
        type R = Status::Register;
        fn get(&self) -> u8 {
            let mut bmc = self.0.borrow_mut();
            if bmc.pending_read {
                bmc.pending_read = false;
                match bmc.response.pop_front() {
                    _ if bmc.stall_read => bmc.stall_read = false,
                    Some(byte) => bmc.output = Some(byte),
                    None if bmc.end_in_error => {
                        bmc.end_in_error = false;
                        bmc.state = ERROR;
                    }
                    None => {
                        bmc.state = IDLE;
                        bmc.output = Some(0);
                    }
                }
                // This read still sees the READ being taken.
                return READ << 6 | 1 << 1;
            }
            bmc.state << 6 | u8::from(bmc.output.is_some()) | (u8::from(bmc.busy) << 1)
        }
    }
    impl Writeable for Command<'_> {
        type T = u8;
        type R = Status::Register;
        fn set(&self, value: u8) {
            let mut bmc = self.0.borrow_mut();
            bmc.writes.push((true, value));
            match value {
                START_WRITE => {
                    bmc.state = WRITE;
                    bmc.request.clear();
                    bmc.output = Some(0);
                }
                END_WRITE => bmc.last = true,
                GET_STATUS_ABORT if bmc.deaf => {}
                GET_STATUS_ABORT => {
                    bmc.aborting = 1;
                    bmc.state = WRITE;
                    bmc.last = false;
                    bmc.pending_read = false;
                    bmc.output = Some(0);
                }
                _ => panic!("unexpected command {value:#x}"),
            }
        }
    }

    fn kcs(bmc: &RefCell<Bmc>) -> Kcs<fstart_core::services::ManualTimer, Data<'_>, Command<'_>> {
        Kcs::with_registers(
            Data(bmc),
            Command(bmc),
            fstart_core::services::ManualTimer::ticking(),
        )
    }

    #[test]
    fn request_framing_puts_the_last_byte_after_end_write() {
        let bmc = RefCell::new(Bmc {
            answer: vec![0x2c << 2, 0x20, 0, 0xaa, 0xbb],
            ..Bmc::default()
        });
        let mut buffer = [0; 8];
        let data = kcs(&bmc)
            .request(0x2e, 0x20, &[1, 2, 3], &mut buffer)
            .unwrap();
        assert_eq!(data, [0xaa, 0xbb]);
        let bmc = bmc.into_inner();
        assert_eq!(bmc.request, [0x2e << 2, 0x20, 1, 2, 3]);
        let commands: Vec<_> = bmc.writes.iter().filter(|(command, _)| *command).collect();
        assert_eq!(commands, [&(true, START_WRITE), &(true, END_WRITE)]);
        let end = bmc
            .writes
            .iter()
            .position(|&w| w == (true, END_WRITE))
            .unwrap();
        assert_eq!(bmc.writes[end + 1], (false, 3));
        // Every response byte but the last is acknowledged with READ_BYTE.
        assert_eq!(bmc.writes[end + 2..], [(false, READ_BYTE); 5]);
    }

    #[test]
    fn request_without_data_ends_with_the_command_and_reports_completion_codes() {
        let bmc = RefCell::new(Bmc {
            answer: vec![0x04, 0x01, 0xc1],
            ..Bmc::default()
        });
        let mut buffer = [0; 8];
        assert_eq!(
            kcs(&bmc).request(0x00, 0x01, &[], &mut buffer),
            Err(Error::Completion(0xc1))
        );
        let bmc = bmc.into_inner();
        assert_eq!(bmc.request, [0x00, 0x01]);
        let end = bmc
            .writes
            .iter()
            .position(|&w| w == (true, END_WRITE))
            .unwrap();
        assert_eq!(bmc.writes[end + 1], (false, 0x01));
    }

    #[test]
    fn transaction_budget_bounds_busy_and_progressing_bmcs() {
        let busy = RefCell::new(Bmc {
            busy: true,
            ..Bmc::default()
        });
        let mut buffer = [0; 8];
        assert_eq!(
            kcs(&busy)
                .with_poll_budget(4)
                .request(0, 1, &[], &mut buffer),
            Err(Error::Timeout)
        );
        assert!(busy.borrow().writes.is_empty());
        // Readiness always succeeds, but the response exceeds both the
        // buffer and the budget. Progress must not reset the timeout.
        let streaming = RefCell::new(Bmc {
            answer: vec![0; 1024],
            ..Bmc::default()
        });
        assert_eq!(
            kcs(&streaming)
                .with_poll_budget(32)
                .request(0, 1, &[], &mut buffer),
            Err(Error::Timeout)
        );
        // The transaction's writes within its budget, then the error exit
        // (GET_STATUS/ABORT, the zero byte, READ), which leaves it idle.
        let streaming = streaming.into_inner();
        let abort = streaming
            .writes
            .iter()
            .position(|&w| w == (true, GET_STATUS_ABORT))
            .unwrap();
        assert!(abort < 1024, "aborted after {abort} writes");
        assert_eq!(
            streaming.writes[abort..],
            [(true, GET_STATUS_ABORT), (false, 0), (false, READ_BYTE)]
        );
        assert_eq!((streaming.state, streaming.output), (IDLE, None));
    }

    /// A transaction that fails in any phase is aborted, and the interface
    /// is idle for the OS again; one whose BMC ignores the abort is stuck.
    #[test]
    fn a_failed_transaction_leaves_the_interface_idle_or_says_it_is_stuck() {
        let answer = vec![0x05 << 2, 0x02, 0, 1, 2, 3];
        let cases = [
            (
                "write",
                Bmc {
                    fail_after: Some(2),
                    ..Bmc::default()
                },
            ),
            (
                "read",
                Bmc {
                    stall_read: true,
                    ..Bmc::default()
                },
            ),
            (
                "closing byte",
                Bmc {
                    end_in_error: true,
                    ..Bmc::default()
                },
            ),
        ];
        for (phase, bmc) in cases {
            let bmc = RefCell::new(Bmc {
                answer: answer.clone(),
                ..bmc
            });
            let mut buffer = [0; 8];
            let mut kcs = kcs(&bmc).with_poll_budget(64);
            let result = kcs.request(0x04, 0x02, &[1, 2, 3], &mut buffer);
            assert!(
                matches!(result, Err(Error::Timeout | Error::State(_))),
                "{phase}: {result:?}"
            );
            assert!(kcs.idle(), "{phase}: idle again");
            let bmc = bmc.into_inner();
            assert_eq!((bmc.state, bmc.output), (IDLE, None), "{phase}");
            assert!(bmc.writes.contains(&(true, GET_STATUS_ABORT)), "{phase}");
        }
        let deaf = RefCell::new(Bmc {
            answer,
            fail_after: Some(1),
            deaf: true,
            ..Bmc::default()
        });
        let mut buffer = [0; 8];
        assert_eq!(
            kcs(&deaf)
                .with_poll_budget(64)
                .request(0x04, 0x02, &[1], &mut buffer),
            Err(Error::Stuck)
        );
        // Two error exits tried, no more.
        let aborts = deaf
            .into_inner()
            .writes
            .iter()
            .filter(|&&w| w == (true, GET_STATUS_ABORT))
            .count();
        assert_eq!(aborts, 2);
    }

    /// One deadline for a request and its cleanup: a BMC that stalls the
    /// request and ignores its aborts costs the poll budget once, not a
    /// budget for the request and another for each abort; the aborts keep
    /// their share of it. A request whose WRITE_START never went out (the
    /// interface busy) is not aborted: the interface is not this caller's.
    #[test]
    fn a_request_and_its_abort_share_one_deadline() {
        let timer = fstart_core::services::ManualTimer::ticking();
        let deaf = RefCell::new(Bmc {
            answer: vec![0x05 << 2, 0x02, 0],
            stall_read: true,
            deaf: true,
            ..Bmc::default()
        });
        let mut buffer = [0; 8];
        let mut counted =
            Kcs::with_registers(Data(&deaf), Command(&deaf), &timer).with_poll_budget(40);
        assert_eq!(
            counted.request(0x04, 0x02, &[1], &mut buffer),
            Err(Error::Stuck)
        );
        // 40 polls * 10 us = 400 us budget (plus small per-call start/end checks).
        assert!(timer.now() <= 450, "{} us", timer.now());
        let deaf = deaf.into_inner();
        let aborts = deaf
            .writes
            .iter()
            .filter(|&&w| w == (true, GET_STATUS_ABORT))
            .count();
        assert!(aborts >= 1, "the abort's share was left for it");

        let busy = RefCell::new(Bmc {
            busy: true,
            ..Bmc::default()
        });
        let mut kcs = kcs(&busy).with_poll_budget(40);
        assert_eq!(kcs.request(0, 1, &[], &mut buffer), Err(Error::Timeout));
        assert!(
            busy.into_inner().writes.is_empty(),
            "no WRITE_START, no abort"
        );
    }

    /// A request dropped while the BMC is busy leaves its transaction
    /// open; [`Kcs::abort`] closes it and returns the BMC's status code.
    #[test]
    fn abort_closes_the_transaction_of_a_dropped_request() {
        let bmc = RefCell::new(Bmc::default());
        let mut kcs = kcs(&bmc);
        let mut buffer = [0; 8];
        {
            // The BMC takes the request and never answers.
            let mut request = core::pin::pin!(kcs.request_async(0x06, 0x01, &[], &mut buffer));
            let mut cx = core::task::Context::from_waker(core::task::Waker::noop());
            assert!(request.as_mut().poll(&mut cx).is_pending());
        }
        assert_eq!(bmc.borrow().state, READ);
        assert!(!kcs.idle());
        assert_eq!(kcs.abort(), Ok(0x83));
        assert!(kcs.idle());
        let bmc = bmc.into_inner();
        assert_eq!((bmc.state, bmc.output), (IDLE, None));
    }

    #[test]
    fn oem_sel_request_and_returned_record_id() {
        let bmc = RefCell::new(Bmc {
            answer: vec![0x2c, 0x44, 0, 0x34, 0x12],
            ..Bmc::default()
        });
        let record = crate::OemSelRecord::new([0x5a; 13]);
        assert_eq!(task::block_on(kcs(&bmc).add_oem_sel(&record)), Ok(0x1234));
        let bmc = bmc.into_inner();
        assert_eq!(&bmc.request[..5], &[0x28, 0x44, 0, 0, 0xe0]);
        assert_eq!(&bmc.request[5..], &[0x5a; 13]);
    }

    #[test]
    fn the_read_phase_ends_idle_without_taking_the_closing_byte_for_data() {
        let bmc = RefCell::new(Bmc {
            answer: vec![0x07 << 2, 0x01, 0, 0x20],
            ..Bmc::default()
        });
        let mut buffer = [0; 8];
        assert_eq!(
            kcs(&bmc).request(crate::NETFN_APP, 0x01, &[], &mut buffer),
            Ok(&[0x20][..])
        );
        let bmc = bmc.into_inner();
        assert_eq!((bmc.state, bmc.output), (IDLE, None));
    }

    #[test]
    fn a_platform_event_carries_the_generator_and_the_event() {
        let bmc = RefCell::new(Bmc {
            answer: vec![0x05 << 2, 0x02, 0],
            ..Bmc::default()
        });
        let record = crate::SelRecord {
            record_id: zerocopy::little_endian::U16::ZERO,
            record_type: 2,
            timestamp: zerocopy::little_endian::U32::ZERO,
            generator_id: zerocopy::little_endian::U16::new(0x21),
            event_message_revision: 4,
            sensor_type: 0x0c,
            sensor_number: 0xff,
            event_dir_type: 0x6f,
            event_data: [0xa5, 3, 21],
        };
        kcs(&bmc).platform_event(&record).unwrap();
        assert_eq!(
            bmc.into_inner().request,
            [0x04 << 2, 0x02, 0x21, 4, 0x0c, 0xff, 0x6f, 0xa5, 3, 21]
        );
    }

    #[test]
    fn an_event_is_logged_as_the_whole_record() {
        let bmc = RefCell::new(Bmc {
            answer: vec![0x0b << 2, 0x44, 0, 7, 0],
            ..Bmc::default()
        });
        let record = crate::SelRecord {
            record_id: zerocopy::little_endian::U16::ZERO,
            record_type: 2,
            timestamp: zerocopy::little_endian::U32::ZERO,
            generator_id: zerocopy::little_endian::U16::new(0x21),
            event_message_revision: 4,
            sensor_type: 0x0c,
            sensor_number: 0xff,
            event_dir_type: 0x6f,
            event_data: [0xa5, 3, 21],
        };
        kcs(&bmc).log_event(&record).unwrap();
        assert_eq!(
            bmc.into_inner().request,
            [
                0x0a << 2,
                0x44,
                0,
                0,
                2,
                0,
                0,
                0,
                0,
                0x21,
                0,
                4,
                0x0c,
                0xff,
                0x6f,
                0xa5,
                3,
                21
            ]
        );
    }

    #[test]
    fn set_acpi_power_state_sets_both_fields() {
        let bmc = RefCell::new(Bmc {
            answer: vec![0x07 << 2, 0x06, 0],
            ..Bmc::default()
        });
        let (system, device) = crate::sleep_power_states(5).unwrap();
        kcs(&bmc).set_acpi_power_state(system, device).unwrap();
        assert_eq!(bmc.into_inner().request, [0x06 << 2, 0x06, 0x85, 0x83]);
        assert_eq!(crate::sleep_power_states(0), Some((0, 0)));
        assert_eq!(crate::sleep_power_states(2), None);
    }

    #[test]
    fn sleep_notify_only_on_an_idle_interface() {
        let notify = crate::SleepNotify {
            kcs_port: DEFAULT_PORT,
            kcs_spacing: 1,
            sw_smi_base: 0xc0,
        };
        let bmc = || {
            RefCell::new(Bmc {
                answer: vec![0x07 << 2, 0x06, 0],
                ..Bmc::default()
            })
        };
        // Not a notification.
        let idle = bmc();
        assert_eq!(notify.report_on(kcs(&idle), 0xe1), None);
        assert_eq!(notify.report_on(kcs(&idle), 0xc2), None);
        // S5.
        assert_eq!(notify.report_on(kcs(&idle), 0xc5), Some(Ok(())));
        assert_eq!(idle.into_inner().request, [0x06 << 2, 0x06, 0x85, 0x83]);
        // The OS's transaction is in progress: nothing is written.
        let busy = bmc();
        busy.borrow_mut().state = READ;
        assert_eq!(notify.report_on(kcs(&busy), 0xc5), None);
        let busy = bmc();
        busy.borrow_mut().busy = true;
        assert_eq!(notify.report_on(kcs(&busy), 0xc5), None);
        assert!(busy.into_inner().writes.is_empty());
    }

    #[test]
    fn async_request_matches_blocking_wire_format_and_overlaps_via_join() {
        let blocking_bmc = RefCell::new(Bmc {
            answer: vec![0x2c << 2, 0x20, 0, 0xaa, 0xbb],
            ..Bmc::default()
        });
        let async_bmc = RefCell::new(Bmc {
            answer: vec![0x2c << 2, 0x20, 0, 0xaa, 0xbb],
            busy: true,
            ..Bmc::default()
        });
        let mut sync_buf = [0; 8];
        let expected = kcs(&blocking_bmc)
            .request(0x2e, 0x20, &[1, 2, 3], &mut sync_buf)
            .unwrap()
            .to_vec();

        let timer = fstart_core::services::ManualTimer::ticking();
        // Poll budget is tight enough that blocking polling without yielding to
        // the sibling (which clears `busy` after 25 us) would time out.
        let mut async_kcs =
            Kcs::with_registers(Data(&async_bmc), Command(&async_bmc), &timer).with_poll_budget(20);
        let mut async_buf = [0; 8];
        let (kcs_res, sibling_done) = task::block_on(task::join(
            async {
                async_kcs
                    .request_async(0x2e, 0x20, &[1, 2, 3], &mut async_buf)
                    .await
                    .map(|d| d.to_vec())
            },
            async {
                task::delay_us(&timer, 25).await;
                async_bmc.borrow_mut().busy = false;
                true
            },
        ));
        assert!(sibling_done);
        assert_eq!(kcs_res.unwrap(), expected);

        let blocking_bmc = blocking_bmc.into_inner();
        let async_bmc = async_bmc.into_inner();
        assert_eq!(async_bmc.request, blocking_bmc.request);
        assert_eq!(async_bmc.writes, blocking_bmc.writes);
        assert_eq!((async_bmc.state, async_bmc.output), (IDLE, None));
    }

    #[test]
    fn async_request_handles_completion_error_abort_and_stuck() {
        let timer = fstart_core::services::ManualTimer::ticking();
        let bmc = RefCell::new(Bmc {
            answer: vec![0x04, 0x01, 0xc1],
            ..Bmc::default()
        });
        let mut buf = [0; 8];
        let mut client = Kcs::with_registers(Data(&bmc), Command(&bmc), &timer);
        assert_eq!(
            task::block_on(client.request_async(0x00, 0x01, &[], &mut buf)),
            Err(Error::Completion(0xc1))
        );
        assert_eq!(bmc.into_inner().request, [0x00, 0x01]);

        let failing = RefCell::new(Bmc {
            answer: vec![0x05 << 2, 0x02, 0, 1, 2],
            fail_after: Some(2),
            ..Bmc::default()
        });
        let mut client =
            Kcs::with_registers(Data(&failing), Command(&failing), &timer).with_poll_budget(64);
        assert!(matches!(
            task::block_on(client.request_async(0x04, 0x02, &[1, 2, 3], &mut buf)),
            Err(Error::Timeout | Error::State(_))
        ));
        assert!(client.idle());
        let failing = failing.into_inner();
        assert_eq!((failing.state, failing.output), (IDLE, None));
        assert!(failing.writes.contains(&(true, GET_STATUS_ABORT)));

        let deaf = RefCell::new(Bmc {
            answer: vec![0x05 << 2, 0x02, 0],
            fail_after: Some(1),
            deaf: true,
            ..Bmc::default()
        });
        let mut client =
            Kcs::with_registers(Data(&deaf), Command(&deaf), &timer).with_poll_budget(64);
        assert_eq!(
            task::block_on(client.request_async(0x04, 0x02, &[1], &mut buf)),
            Err(Error::Stuck)
        );
    }
}
