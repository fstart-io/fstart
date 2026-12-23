//! The C2P mailbox (PSP_APOB §3.1).
//!
//! Three dwords at `PSP_BAR + 0x10570`: command/status, buffer address low
//! and high. The x86 side waits for the PSP to be ready, writes the physical
//! address of a command buffer, writes the command id and waits for the PSP
//! to clear it again.
//!
//! Per PSP generation (AGESA, instruction-checked except where noted; RV
//! as the native Picasso flow found it on the Vilboz):
//!
//! | | Naples, Zeppelin (ZP) | Picasso (RV) | Rome (SSP) | Milan (GN) |
//! |---|---|---|---|---|
//! | precheck | wait for bit 29, 30 (or 31); recovery iff only 30 | bit 30 set: recovery | as RV | as RV |
//! | done | `READY` and no command | as ZP | no command | as SSP |
//! | status | `cmd[15:0]`, the header status or a changed header size is an error (AGESA Naples ignores them) | as ZP | copied into the buffer header, `!= 0` is an error | `cmd[15:0] != 0` is an error |
//!
//! Matisse and Vermeer use the SSP command/status rules, preserving bits
//! 30:24 in the command write (MSI AmdPspPeiV2Ssp 0x09e7058b and
//! AmdPspDxeV2Ssp RVA 0x4913), but have their own command support.
//!
//! Every poll checks for an all-ones register and the recovery firmware.
//! [`Session`] owns a mailbox and its buffer for a boot flow.
//!
//! AGESA waits forever in every loop; here each wait is bounded by
//! [`Mailbox::with_timeout`] (default 1 s, PSP_APOB §5).

use core::marker::PhantomData;
use core::sync::atomic::{Ordering, fence};

use fstart_core::services::timer::Timer;
use fstart_pci::ConfigRegionAccess;
use tock_registers::interfaces::{Readable, Writeable};
use tock_registers::{RegisterLongName, register_bitfields};
use zerocopy::IntoBytes;

use super::Variant;
use super::command::{C2pBuffer, Command};
use crate::smn::{Smn, SmnAddr};

register_bitfields![u32,
    /// C2P command/status register (`MP0_C2PMSG_28`).
    pub C2P_CMD [
        /// Command result, valid once `COMMAND` reads 0 again.
        STATUS OFFSET(0) NUMBITS(16) [],
        /// Command id; the PSP clears it when done.
        COMMAND OFFSET(16) NUMBITS(8) [],
        /// The flags the PSP reports, `NORMAL` and `RECOVERY` among them:
        /// what a command write puts there is [`Flags`].
        FLAGS OFFSET(24) NUMBITS(7) [],
        /// Naples: AGESA waits for this or `RECOVERY` before the first
        /// command; set in normal mode, meaning not public (PSP_APOB §7).
        /// Brh: `ResetRequired`, set before tOS shows `READY` (S4056 V241
        /// `AmdPspPeiV2Brh` `75cd901c` warm-resets on it only with an A/B
        /// PSP directory, after `READY`).
        NORMAL OFFSET(29) NUMBITS(1) [],
        /// The PSP booted its recovery firmware; no commands are accepted.
        RECOVERY OFFSET(30) NUMBITS(1) [],
        /// The PSP accepts a command.
        READY OFFSET(31) NUMBITS(1) [],
    ]
];

/// Offset of the command register in the PSP BAR (ZP/RV/SSP/GN/RS).
pub const C2P_MMIO_OFFSET: u64 = 0x1_0570;

/// Offset of the command register in the Brh (Family 1Ah) PSP BAR:
/// `0x10900 + 0x70` (S4056 V241 `AmdPspP2CmboxV2Mcm` table at `0x75c0`).
pub const C2P_MMIO_OFFSET_BRH: u64 = 0x1_0970;

/// SMN address of the command register: MP0 `0x380_0000 + 0x1_0500 + 28 * 4`
/// (Oxide's public Milan driver, PSP_APOB §3.1). AGESA never uses it; it is
/// proven for Milan only, Naples and Rome are unproven.
pub const C2P_SMN: SmnAddr = 0x0381_0570;

/// SMN address of the Brh command register, the MP0 view of
/// [`C2P_MMIO_OFFSET_BRH`] (V241 `AmdPspPeiV2Brh` `75cda1a7` selects it for
/// mailbox version 2; the S4056 reads the same value through the BAR).
pub const C2P_SMN_BRH: SmnAddr = 0x0381_0970;

/// The three mailbox dwords.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum C2pReg {
    /// Command/status ([`C2P_CMD`]).
    Cmd = 0,
    /// Buffer physical address, bits 31:0.
    BufLo = 4,
    /// Buffer physical address, bits 63:32 (AGESA always writes 0).
    BufHi = 8,
}

/// Access to the mailbox dwords; implemented for MMIO and SMN, and by test
/// models.
pub trait C2pTransport {
    fn read(&self, reg: C2pReg) -> u32;
    fn write(&self, reg: C2pReg, value: u32);
}

/// A mailbox dword with the bitfields `R`, for the tock-registers
/// interfaces.
struct Reg<'a, T, R: RegisterLongName = ()> {
    transport: &'a T,
    reg: C2pReg,
    _reg: PhantomData<R>,
}

impl<'a, T, R: RegisterLongName> Reg<'a, T, R> {
    fn new(transport: &'a T, reg: C2pReg) -> Self {
        Self {
            transport,
            reg,
            _reg: PhantomData,
        }
    }
}

impl<T: C2pTransport, R: RegisterLongName> Readable for Reg<'_, T, R> {
    type T = u32;
    type R = R;

    fn get(&self) -> u32 {
        self.transport.read(self.reg)
    }
}

impl<T: C2pTransport, R: RegisterLongName> Writeable for Reg<'_, T, R> {
    type T = u32;
    type R = R;

    fn set(&self, value: u32) {
        self.transport.write(self.reg, value)
    }
}

/// The mailbox through the PSP BAR (the AGESA path).
#[derive(Debug, Clone, Copy)]
pub struct MmioTransport {
    cmd: usize,
}

impl MmioTransport {
    /// The mailbox of the PSP whose BAR is at `bar` using the legacy
    /// [`C2P_MMIO_OFFSET`] (`0x1_0570`).
    ///
    /// # Safety
    /// `bar` is an enabled PSP BAR mapped uncached and identity mapped.
    pub const unsafe fn new(bar: u64) -> Self {
        // SAFETY: forwarded to `new_at`.
        unsafe { Self::new_at(bar, C2P_MMIO_OFFSET) }
    }

    /// The mailbox of the PSP whose BAR is at `bar` with C2P register
    /// block at `offset` (e.g. [`C2P_MMIO_OFFSET`] or [`C2P_MMIO_OFFSET_BRH`]).
    ///
    /// # Safety
    /// `bar + offset` is an enabled PSP C2P mailbox mapped uncached and
    /// identity mapped.
    pub const unsafe fn new_at(bar: u64, offset: u64) -> Self {
        Self {
            cmd: (bar + offset) as usize,
        }
    }
}

impl C2pTransport for MmioTransport {
    fn read(&self, reg: C2pReg) -> u32 {
        // SAFETY: the constructor's contract.
        unsafe { fstart_core::mmio::read32((self.cmd + reg as usize) as *const u32) }
    }

    fn write(&self, reg: C2pReg, value: u32) {
        // SAFETY: the constructor's contract.
        unsafe { fstart_core::mmio::write32((self.cmd + reg as usize) as *mut u32, value) }
    }
}

/// The mailbox through SMN, usable before the BAR exists. Proven on Milan
/// (see [`C2P_SMN`]) and, for waiting on `READY`, on Brh
/// ([`C2P_SMN_BRH`]).
#[derive(Clone, Copy)]
pub struct SmnTransport<P> {
    smn: Smn<P>,
    cmd: SmnAddr,
}

impl<P: ConfigRegionAccess> SmnTransport<P> {
    /// The mailbox of the socket whose SMN `smn` reaches, at [`C2P_SMN`].
    ///
    /// # Safety
    /// The caller owns the SMN index/data pair while the transport is used.
    pub const unsafe fn new(smn: Smn<P>) -> Self {
        // SAFETY: forwarded to `new_at`.
        unsafe { Self::new_at(smn, C2P_SMN) }
    }

    /// The mailbox whose command register is at SMN `cmd` (e.g.
    /// [`C2P_SMN`] or [`C2P_SMN_BRH`]).
    ///
    /// # Safety
    /// The caller owns the SMN index/data pair while the transport is used.
    pub const unsafe fn new_at(smn: Smn<P>, cmd: SmnAddr) -> Self {
        Self { smn, cmd }
    }
}

impl<P: ConfigRegionAccess> C2pTransport for SmnTransport<P> {
    fn read(&self, reg: C2pReg) -> u32 {
        self.smn.read32(self.cmd + reg as u32)
    }

    fn write(&self, reg: C2pReg, value: u32) {
        self.smn.write32(self.cmd + reg as u32, value)
    }
}

/// Which wait timed out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// Naples: waiting for bit 29 or 30 before the first command.
    Boot,
    /// Waiting for `READY` with no command pending.
    Ready,
    /// Waiting for the PSP to clear the command.
    Done,
}

/// Mailbox errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PspError {
    /// The PSP runs its recovery firmware and takes no commands.
    Recovery,
    /// A bounded wait expired (AGESA waits forever).
    Timeout(Wait),
    /// The PSP reported a non-zero status for `command`.
    Status { command: u8, status: u32 },
    /// The command register reads all-ones.
    Unavailable,
    /// No donor of this generation sends `command`; refused (fail closed).
    Unsupported { command: u8, generation: Variant },
    /// The PSP changed the buffer size of `command` (RV, ZP).
    Size { command: u8, size: u32 },
    /// An earlier transaction of the [`Session`] failed: the PSP may still
    /// own its buffer.
    Poisoned,
    /// The [`Session`] sent BootDone.
    Finished,
    /// The [`Session`] storage isn't below 4 GiB.
    Placement,
}

impl PspError {
    /// Whether the PSP may still own the command's buffer: a wait ended
    /// without the command's completion (a timeout, an aperture that went
    /// away, the recovery firmware). A refused or completed command, or one
    /// never sent, left it.
    pub const fn uncertain(&self) -> bool {
        matches!(self, Self::Timeout(_) | Self::Unavailable | Self::Recovery)
    }

    /// A name and a number (the status, the command), for logs without
    /// `Debug`.
    pub const fn parts(&self) -> (&'static str, u32) {
        match *self {
            Self::Recovery => ("recovery firmware", 0),
            Self::Timeout(Wait::Boot) => ("boot wait timeout", 0),
            Self::Timeout(Wait::Ready) => ("ready timeout", 0),
            Self::Timeout(Wait::Done) => ("completion timeout", 0),
            Self::Status { status, .. } => ("status", status),
            Self::Unavailable => ("unavailable", 0),
            Self::Unsupported { command, .. } => ("unsupported command", command as u32),
            Self::Size { size, .. } => ("buffer size", size),
            Self::Poisoned => ("poisoned by an earlier failure", 0),
            Self::Finished => ("after BootDone", 0),
            Self::Placement => ("buffer placement", 0),
        }
    }
}

/// Default bound for each wait.
pub const DEFAULT_TIMEOUT_US: u64 = 1_000_000;
const POLL_US: u64 = 10;

/// What a command write does with the flags the PSP reports in the command
/// register ([`C2P_CMD::FLAGS`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flags {
    /// Written 0, as READY and the status are.
    Cleared,
    /// Written back as they read: they outlast the command.
    Kept,
}

/// One PSP's C2P mailbox.
pub struct Mailbox<T> {
    transport: T,
    generation: Variant,
    flags: Flags,
    timeout_us: u64,
}

impl<T: C2pTransport> Mailbox<T> {
    pub const fn new(transport: T, generation: Variant) -> Self {
        Self {
            transport,
            generation,
            flags: match generation {
                Variant::Client => Flags::Kept,
                _ => Flags::Cleared,
            },
            timeout_us: DEFAULT_TIMEOUT_US,
        }
    }

    /// What a command write does with the register's flags, for a PSP
    /// whose commands don't clear them.
    pub const fn with_flags(mut self, flags: Flags) -> Self {
        self.flags = flags;
        self
    }

    /// Bound each wait to `timeout_us` microseconds.
    pub const fn with_timeout(mut self, timeout_us: u64) -> Self {
        self.timeout_us = timeout_us;
        self
    }

    pub const fn silicon(&self) -> Variant {
        self.generation
    }

    fn cmd(&self) -> Reg<'_, T, C2P_CMD::Register> {
        Reg::new(&self.transport, C2pReg::Cmd)
    }

    /// The value of the command register once `done` holds, checked on
    /// every poll: all-ones is an unavailable aperture and the recovery
    /// firmware takes no commands.
    fn wait(
        &self,
        timer: &impl Timer,
        what: Wait,
        done: impl Fn(u32) -> bool,
    ) -> Result<u32, PspError> {
        let mut waited = 0;
        loop {
            let value = self.cmd().get();
            if value == u32::MAX {
                return Err(PspError::Unavailable);
            }
            if self.recovery(value) {
                return Err(PspError::Recovery);
            }
            if done(value) {
                return Ok(value);
            }
            if waited >= self.timeout_us {
                return Err(PspError::Timeout(what));
            }
            timer.delay_us(POLL_US);
            waited += POLL_US;
        }
    }

    /// Whether `value` says the PSP runs its recovery firmware: on ZP iff
    /// only bit 30 of bits 29/30 is set, elsewhere bit 30 (PSP_APOB §3.1).
    fn recovery(&self, value: u32) -> bool {
        let recovery = C2P_CMD::RECOVERY.is_set(value);
        match self.generation {
            Variant::Zp => recovery && !C2P_CMD::NORMAL.is_set(value),
            Variant::Rv | Variant::Ssp | Variant::Gn | Variant::Client => recovery,
        }
    }

    /// The generation's precheck. ZP (`ffe04f85`) spins until bit 29 or 30
    /// is set; a Zeppelin PSP that only shows READY passes as well (the
    /// native MJ11 flow saw nothing else).
    fn precheck(&self, timer: &impl Timer) -> Result<(), PspError> {
        let any = |v| {
            C2P_CMD::NORMAL.is_set(v) || C2P_CMD::RECOVERY.is_set(v) || C2P_CMD::READY.is_set(v)
        };
        match self.generation {
            Variant::Zp => self.wait(timer, Wait::Boot, any),
            Variant::Rv | Variant::Ssp | Variant::Gn | Variant::Client => {
                self.wait(timer, Wait::Boot, |_| true)
            }
        }
        .map(drop)
    }

    /// Wait until the PSP accepts a command: `READY` with none pending.
    /// Returns the command register. Brh's tOS sets `READY` some hundred
    /// milliseconds after x86 starts (S4056: 394 ms, from `0x2000_0000`).
    pub fn wait_ready(&self, timer: &impl Timer) -> Result<u32, PspError> {
        self.precheck(timer)?;
        let ready = |v| C2P_CMD::READY.is_set(v) && C2P_CMD::COMMAND.read(v) == 0;
        self.wait(timer, Wait::Ready, ready)
    }

    /// Send command `id` with the buffer at physical address `buffer` and
    /// return `cmd[15:0]` after completion. Status policy is the caller's.
    fn transact(&self, timer: &impl Timer, id: u8, buffer: u64) -> Result<u16, PspError> {
        self.wait_ready(timer)?;
        let ready = |v| C2P_CMD::READY.is_set(v) && C2P_CMD::COMMAND.read(v) == 0;
        Reg::<T>::new(&self.transport, C2pReg::BufLo).set(buffer as u32);
        Reg::<T>::new(&self.transport, C2pReg::BufHi).set((buffer >> 32) as u32);
        // The buffer must be in memory before the PSP sees the command.
        fence(Ordering::SeqCst);
        let flags = match self.flags {
            Flags::Cleared => 0,
            Flags::Kept => self.cmd().read(C2P_CMD::FLAGS),
        };
        // READY is written 0 ("clear the ready bit", GN `ffcf4e08`).
        self.cmd()
            .write(C2P_CMD::COMMAND.val(id.into()) + C2P_CMD::FLAGS.val(flags));
        // The native RV/ZP flows also wait for READY again.
        let value = match self.generation {
            Variant::Rv | Variant::Zp => self.wait(timer, Wait::Done, ready)?,
            Variant::Ssp | Variant::Gn | Variant::Client => {
                self.wait(timer, Wait::Done, |v| C2P_CMD::COMMAND.read(v) == 0)?
            }
        };
        fence(Ordering::SeqCst);
        Ok(C2P_CMD::STATUS.read(value) as u16)
    }

    /// Send the command in `buffer` and apply the generation's status rule:
    /// SSP copies the status into the header (as AGESA PEI does), GN checks
    /// `cmd[15:0]`, and RV and ZP check `cmd[15:0]` and the status and size
    /// the PSP writes into the header (the native flows; AGESA Naples
    /// ignores the status, fail closed here). A non-zero status is an error.
    ///
    /// The buffer is passed by its address: firmware runs identity mapped.
    pub fn send<C: Command>(
        &self,
        timer: &impl Timer,
        buffer: &mut C2pBuffer<C>,
    ) -> Result<(), PspError> {
        if !C::supported(self.generation) {
            return Err(PspError::Unsupported {
                command: C::ID,
                generation: self.generation,
            });
        }
        let address = core::ptr::from_mut(buffer) as u64;
        let size = buffer.header.size;
        let status = self.transact(timer, C::ID, address)?;
        // The PSP may have written the buffer behind the compiler's back.
        let bytes = buffer.header.as_mut_bytes().iter_mut();
        for byte in bytes.chain(buffer.request.as_mut_bytes()) {
            // SAFETY: a byte of the exclusively borrowed buffer.
            *byte = unsafe { fstart_core::mmio::read8(byte) };
        }
        let error = |status: u32| PspError::Status {
            command: C::ID,
            status,
        };
        match self.generation {
            Variant::Ssp | Variant::Client => {
                buffer.header.status = status.into();
                match status {
                    0 => Ok(()),
                    s => Err(error(s.into())),
                }
            }
            Variant::Gn => match status {
                0 => Ok(()),
                s => Err(error(s.into())),
            },
            Variant::Rv | Variant::Zp => match (status, buffer.header.status) {
                (0, 0) if buffer.header.size == size => Ok(()),
                (0, 0) => Err(PspError::Size {
                    command: C::ID,
                    size: buffer.header.size,
                }),
                (0, s) => Err(error(s)),
                (s, _) => Err(error(s.into())),
            },
        }
    }

    /// [`send`](Self::send) from SMM with the SMM flag set around it, as
    /// AGESA does for SxInfo and LockFCHReg (PSP_APOB §3.4: the flag byte is
    /// at `+0xc00` of the C2P SMM buffer page).
    ///
    /// # Safety
    /// `flag` is the SMM flag byte registered with SmmInfo.
    pub unsafe fn send_in_smm<C: Command>(
        &self,
        timer: &impl Timer,
        buffer: &mut C2pBuffer<C>,
        flag: *mut u8,
    ) -> Result<(), PspError> {
        // SAFETY: the caller's contract.
        unsafe { fstart_core::mmio::write8(flag, 1) };
        let result = self.send(timer, buffer);
        // SAFETY: as above.
        unsafe { fstart_core::mmio::write8(flag, 0) };
        result
    }
}

/// The bytes a [`Session`] lends its commands: firmware storage below
/// 4 GiB, retained through reset. Room for the largest command, SmmInfo.
#[repr(C, align(32))]
pub struct Storage(core::mem::MaybeUninit<[u8; STORAGE_BYTES]>);
const STORAGE_BYTES: usize = 0x120;
impl Storage {
    pub const fn new() -> Self {
        Self(core::mem::MaybeUninit::uninit())
    }
}
impl Default for Storage {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ready,
    Poisoned,
    Finished,
}

/// The one owner of a PSP's mailbox in a boot flow. Its commands use one
/// retained buffer: a failed transaction may leave the PSP owning it, so
/// the session refuses all later commands, and none follow BootDone.
pub struct Session<T> {
    mailbox: Mailbox<T>,
    storage: &'static mut Storage,
    state: State,
    not_send_sync: PhantomData<*mut ()>,
}

impl<T: C2pTransport> Session<T> {
    /// `storage` is identity mapped and reserved from the OS until reset.
    pub fn new(mailbox: Mailbox<T>, storage: &'static mut Storage) -> Result<Self, PspError> {
        let start = core::ptr::from_mut(storage) as u64;
        // Host tests run above 4 GiB.
        if start == 0 || (cfg!(not(test)) && start + size_of::<Storage>() as u64 > 1 << 32) {
            return Err(PspError::Placement);
        }
        Ok(Self {
            mailbox,
            storage,
            state: State::Ready,
            not_send_sync: PhantomData,
        })
    }

    /// Send `request` and return the buffer as the PSP left it.
    pub fn send<C: Command>(
        &mut self,
        timer: &impl Timer,
        request: C,
    ) -> Result<C2pBuffer<C>, PspError> {
        const {
            assert!(
                size_of::<C2pBuffer<C>>() <= STORAGE_BYTES
                    && align_of::<C2pBuffer<C>>() <= align_of::<Storage>()
            )
        };
        match self.state {
            State::Poisoned => return Err(PspError::Poisoned),
            State::Finished => return Err(PspError::Finished),
            State::Ready => {}
        }
        // Sticky until the transaction completed: the PSP may still read or
        // write the buffer.
        self.state = State::Poisoned;
        let buffer = self.storage.0.as_mut_ptr().cast::<C2pBuffer<C>>();
        // SAFETY: the storage is aligned and large enough (checked above),
        // exclusively ours and no transaction is pending on it.
        let buffer = unsafe {
            buffer.write(C2pBuffer::new(request));
            &mut *buffer
        };
        if C::ID == super::command::BootDone::ID {
            // Never retried, whatever the outcome.
            self.state = State::Finished;
            return self.mailbox.send(timer, buffer).map(|()| *buffer);
        }
        self.mailbox.send(timer, buffer)?;
        self.state = State::Ready;
        Ok(*buffer)
    }

    /// As [`Self::send`], for a request the boot can do without: one the
    /// PSP completed with a refusal leaves the session usable. After an
    /// uncertain end ([`PspError::uncertain`]) the PSP may still own the
    /// buffer, and the session takes no further command, as with `send`.
    pub fn send_optional<C: Command>(
        &mut self,
        timer: &impl Timer,
        request: C,
    ) -> Result<C2pBuffer<C>, PspError> {
        if self.state != State::Ready {
            return self.send(timer, request);
        }
        let result = self.send(timer, request);
        let refused = matches!(result, Err(error) if !error.uncertain());
        // Never out of `Finished`: BootDone ends the session.
        if refused && self.state == State::Poisoned {
            self.state = State::Ready;
        }
        result
    }

    /// The generation of its PSP.
    pub const fn silicon(&self) -> Variant {
        self.mailbox.silicon()
    }

    /// Whether BootDone was sent.
    pub fn finished(&self) -> bool {
        self.state == State::Finished
    }
}

#[cfg(test)]
pub(crate) mod model {
    //! A PSP mailbox model: completes each command through a handler.
    use std::cell::RefCell;

    use super::*;

    pub struct Psp {
        pub cmd: u32,
        pub buf: u64,
        /// Commands seen, with the buffer address.
        pub log: Vec<(u8, u64)>,
        /// Completion: `(command, buffer) -> status`.
        pub handler: Box<dyn Fn(u8, u64) -> u16>,
        /// Polls until `READY` shows (Naples boot wait / busy PSP).
        pub busy_polls: u32,
        /// Never complete commands.
        pub hang: bool,
    }

    pub struct Model(pub RefCell<Psp>);

    impl Model {
        pub fn new(cmd: u32, handler: impl Fn(u8, u64) -> u16 + 'static) -> Self {
            Self(RefCell::new(Psp {
                cmd,
                buf: 0,
                log: Vec::new(),
                handler: Box::new(handler),
                busy_polls: 0,
                hang: false,
            }))
        }
    }

    impl C2pTransport for &Model {
        fn read(&self, reg: C2pReg) -> u32 {
            let mut p = self.0.borrow_mut();
            match reg {
                C2pReg::Cmd if p.busy_polls > 0 => {
                    p.busy_polls -= 1;
                    0
                }
                C2pReg::Cmd => p.cmd,
                C2pReg::BufLo => p.buf as u32,
                C2pReg::BufHi => (p.buf >> 32) as u32,
            }
        }

        fn write(&self, reg: C2pReg, value: u32) {
            let mut p = self.0.borrow_mut();
            match reg {
                C2pReg::BufLo => p.buf = (p.buf & !0xffff_ffff) | u64::from(value),
                C2pReg::BufHi => p.buf = (p.buf & 0xffff_ffff) | u64::from(value) << 32,
                C2pReg::Cmd => {
                    let id = (value >> 16) as u8;
                    let buf = p.buf;
                    p.log.push((id, buf));
                    p.cmd = if p.hang {
                        value
                    } else {
                        let status = (p.handler)(id, buf);
                        p.cmd & 0x6000_0000 | 0x8000_0000 | u32::from(status)
                    };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::model::Model;
    use super::*;
    use crate::psp::command::{BootDone, DisableDrtm, Header, LockDfReg};
    use fstart_core::services::ManualTimer;

    const READY: u32 = 0x8000_0000;

    #[test]
    fn sends_buffer_and_command() {
        let model = Model::new(READY, |_, _| 0);
        let mbox = Mailbox::new(&model, Variant::Ssp);
        let mut buf = C2pBuffer::new(LockDfReg);
        mbox.send(&ManualTimer::new(), &mut buf).unwrap();
        let addr = core::ptr::from_ref(&buf) as u64;
        assert_eq!(model.0.borrow().log, [(0x1b, addr)]);
        assert_eq!(addr % 32, 0, "AGESA aligns buffers to 32 bytes");
        assert_eq!(buf.header, Header { size: 8, status: 0 });
    }

    #[test]
    fn recovery_is_refused() {
        for generation in [Variant::Ssp, Variant::Gn] {
            let model = Model::new(READY | 1 << 30, |_, _| 0);
            let mbox = Mailbox::new(&model, generation);
            let err = mbox.send(&ManualTimer::new(), &mut C2pBuffer::new(BootDone));
            assert_eq!(err, Err(PspError::Recovery));
            assert!(model.0.borrow().log.is_empty());
        }
        // Naples: recovery iff bit 30 without bit 29.
        let model = Model::new(READY | 1 << 30, |_, _| 0);
        let mbox = Mailbox::new(&model, Variant::Zp);
        assert_eq!(
            mbox.send(&ManualTimer::new(), &mut C2pBuffer::new(BootDone)),
            Err(PspError::Recovery)
        );
        let model = Model::new(READY | 3 << 29, |_, _| 0);
        let mbox = Mailbox::new(&model, Variant::Zp);
        assert_eq!(
            mbox.send(&ManualTimer::new(), &mut C2pBuffer::new(BootDone)),
            Ok(())
        );
    }

    #[test]
    fn naples_waits_for_boot_bits_bounded() {
        let model = Model::new(READY | 1 << 29, |_, _| 0);
        model.0.borrow_mut().busy_polls = 5;
        let mbox = Mailbox::new(&model, Variant::Zp);
        mbox.send(&ManualTimer::new(), &mut C2pBuffer::new(BootDone))
            .unwrap();

        // A Zeppelin PSP showing only READY passes.
        let model = Model::new(READY, |_, _| 0);
        let mbox = Mailbox::new(&model, Variant::Zp);
        mbox.send(&ManualTimer::new(), &mut C2pBuffer::new(BootDone))
            .unwrap();

        // Bits 29-31 never set: bounded.
        let model = Model::new(0, |_, _| 0);
        let mbox = Mailbox::new(&model, Variant::Zp).with_timeout(100);
        assert_eq!(
            mbox.send(&ManualTimer::new(), &mut C2pBuffer::new(BootDone)),
            Err(PspError::Timeout(Wait::Boot))
        );
    }

    #[test]
    fn done_wait_is_bounded() {
        let model = Model::new(READY, |_, _| 0);
        model.0.borrow_mut().hang = true;
        let mbox = Mailbox::new(&model, Variant::Gn).with_timeout(1000);
        assert_eq!(
            mbox.send(&ManualTimer::new(), &mut C2pBuffer::new(BootDone)),
            Err(PspError::Timeout(Wait::Done))
        );
    }

    #[test]
    fn status_rules_per_generation() {
        let failing = |generation| {
            let model = Model::new(READY | 1 << 29, |_, _| 5);
            let mbox = Mailbox::new(&model, generation);
            let mut buf = C2pBuffer::new(LockDfReg);
            (mbox.send(&ManualTimer::new(), &mut buf), buf.header.status)
        };
        let status = Err(PspError::Status {
            command: 0x1b,
            status: 5,
        });
        // AGESA Naples ignores it; fail closed as the native Zeppelin flow.
        assert_eq!(failing(Variant::Zp), (status, 0));
        assert_eq!(failing(Variant::Ssp), (status, 5));
        assert_eq!(failing(Variant::Gn), (status, 0));
    }

    #[test]
    fn a_session_poisons_on_failure_and_ends_with_boot_done() {
        use crate::psp::command::{BootDone, Default32, LockDfReg};
        fn storage() -> &'static mut Storage {
            std::boxed::Box::leak(std::boxed::Box::new(Storage::new()))
        }
        let model = Model::new(READY, |_, _| 0);
        let mut session = Session::new(Mailbox::new(&model, Variant::Rv), storage()).unwrap();
        let buffer = session
            .send(&ManualTimer::new(), Default32::<LockDfReg>::new())
            .unwrap();
        // The native 32-byte default buffer.
        assert_eq!(buffer.header.size, 32);
        session
            .send(&ManualTimer::new(), Default32::<BootDone>::new())
            .unwrap();
        assert!(session.finished());
        assert_eq!(
            session
                .send(&ManualTimer::new(), Default32::<LockDfReg>::new())
                .err(),
            Some(PspError::Finished)
        );
        assert_eq!(model.0.borrow().log.len(), 2);

        let hung = Model::new(READY, |_, _| 0);
        hung.0.borrow_mut().hang = true;
        let mailbox = Mailbox::new(&hung, Variant::Rv).with_timeout(100);
        let mut session = Session::new(mailbox, storage()).unwrap();
        assert_eq!(
            session
                .send(&ManualTimer::new(), Default32::<LockDfReg>::new())
                .err(),
            Some(PspError::Timeout(Wait::Done))
        );
        assert_eq!(
            session
                .send(&ManualTimer::new(), Default32::<LockDfReg>::new())
                .err(),
            Some(PspError::Poisoned)
        );
    }

    #[test]
    fn a_refused_optional_command_leaves_the_session_usable() {
        use crate::psp::command::{Default32, LockDfReg};
        let send = |status, hang| {
            let model = Model::new(READY, move |_, _| status);
            model.0.borrow_mut().hang = hang;
            let storage = std::boxed::Box::leak(std::boxed::Box::new(Storage::new()));
            let mailbox = Mailbox::new(&model, Variant::Client).with_timeout(100);
            let mut session = Session::new(mailbox, storage).unwrap();
            let request = Default32::<LockDfReg>::new();
            let first = session.send_optional(&ManualTimer::new(), request).err();
            let second = session.send_optional(&ManualTimer::new(), request).err();
            (first, second)
        };
        let refused = Some(PspError::Status {
            command: 0x1b,
            status: 5,
        });
        assert_eq!(send(5, false), (refused, refused));
        let (first, second) = send(0, true);
        assert_eq!(first, Some(PspError::Timeout(Wait::Done)));
        assert_eq!(second, Some(PspError::Poisoned));
    }

    #[test]
    fn recovery_or_an_unavailable_aperture_during_completion_fails() {
        // Recovery firmware shows no pending command, which a completion
        // wait on COMMAND alone would take as done.
        for (value, error) in [
            (1 << 30, PspError::Recovery),
            (u32::MAX, PspError::Unavailable),
        ] {
            let model = Model::new(value, |_, _| 0);
            for variant in [Variant::Rv, Variant::Ssp, Variant::Gn] {
                let mbox = Mailbox::new(&model, variant);
                let done = |v| C2P_CMD::COMMAND.read(v) == 0;
                assert_eq!(mbox.wait(&ManualTimer::new(), Wait::Done, done), Err(error));
            }
        }
    }

    #[test]
    fn rv_checks_the_command_and_the_header_status() {
        let send = |cmd, header_status: u32| {
            let model = Model::new(cmd, move |_, buffer| {
                // The PSP writes the header status of the buffer it got.
                unsafe { fstart_core::mmio::write32((buffer as *mut u32).add(1), header_status) };
                0
            });
            let mbox = Mailbox::new(&model, Variant::Rv);
            mbox.send(&ManualTimer::new(), &mut C2pBuffer::new(LockDfReg))
        };
        assert_eq!(send(READY, 0), Ok(()));
        assert_eq!(
            send(READY, 7),
            Err(PspError::Status {
                command: 0x1b,
                status: 7
            })
        );
        assert_eq!(send(u32::MAX, 0), Err(PspError::Unavailable));
        assert_eq!(send(READY | 1 << 30, 0), Err(PspError::Recovery));
    }

    #[test]
    fn milan_only_commands_fail_closed() {
        let model = Model::new(READY, |_, _| 0);
        let mbox = Mailbox::new(&model, Variant::Ssp);
        assert_eq!(
            mbox.send(&ManualTimer::new(), &mut C2pBuffer::new(DisableDrtm::new())),
            Err(PspError::Unsupported {
                command: 0x62,
                generation: Variant::Ssp
            })
        );
    }

    #[test]
    fn smn_transport_addresses() {
        use crate::smn::model::Model as Pci;
        let pci = Pci::default();
        pci.0.borrow_mut().smn.insert((0, C2P_SMN), READY);
        let transport = unsafe { SmnTransport::new(Smn::on_bus(pci.clone(), 0)) };
        transport.write(C2pReg::BufLo, 0x1234_5000);
        transport.write(C2pReg::BufHi, 0);
        assert_eq!(transport.read(C2pReg::Cmd), READY);
        let s = pci.0.borrow();
        assert_eq!(s.smn[&(0, 0x0381_0574)], 0x1234_5000);
        assert_eq!(s.smn[&(0, 0x0381_0578)], 0);
        drop(s);
        let brh = unsafe { SmnTransport::new_at(Smn::on_bus(pci.clone(), 0), C2P_SMN_BRH) };
        brh.write(C2pReg::BufLo, 0x5678_9000);
        assert_eq!(pci.0.borrow().smn[&(0, 0x0381_0974)], 0x5678_9000);
    }

    /// Brh shows `ResetRequired` (bit 29) without `READY` until tOS is up;
    /// the wait is bounded and sends nothing.
    #[test]
    fn waits_for_tos_ready() {
        let model = Model::new(READY | 1 << 29, |_, _| 0);
        model.0.borrow_mut().busy_polls = 5;
        let mbox = Mailbox::new(&model, Variant::Gn);
        assert_eq!(mbox.wait_ready(&ManualTimer::new()), Ok(READY | 1 << 29));
        assert!(model.0.borrow().log.is_empty());

        let model = Model::new(1 << 29, |_, _| 0);
        let mbox = Mailbox::new(&model, Variant::Gn).with_timeout(100);
        assert_eq!(
            mbox.wait_ready(&ManualTimer::new()),
            Err(PspError::Timeout(Wait::Ready))
        );
    }
}
