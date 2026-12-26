// SPDX-License-Identifier: MIT OR Apache-2.0
//! Panic-free AMD SPI100 command engine for the flash requests
//! the PSP sends to SMM: its regions (P2C `0x83..=0x86`) and the part's
//! replay-protected counters (`0x88..=0x89`).
//!
//! Uses only the SPI100 FIFO registers at [`super::SPI_BASE`] with no `rflasher`
//! or panicking slice indexing so the SMM handler links panic-free.

use fstart_core::{
    mmio::{MmioReadOnly, MmioReadWrite},
    services::timer::Timer,
};
use fstart_smm::AllHeld;
use tock_registers::{
    fields::FieldValue,
    interfaces::{ReadWriteable, Readable, Writeable},
    register_bitfields, register_structs,
};

use super::{
    Cntrl0, ERASE_SIZE, Extent, PAGE_SIZE, PROGRAM_CHUNK, Rpmc, RpmcBusy, SPI_BASE, SpiMode,
    Status, bus::Claim,
};

const FIFO_DEPTH: usize = 71;
const MAX_READ_CHUNK: usize = 64;

const CMD_WREN: u8 = 0x06;
const CMD_RDSR: u8 = 0x05;
const CMD_READ: u8 = 0x03;
const CMD_PP: u8 = 0x02;
const CMD_SE_20: u8 = 0x20;
const CMD_WRDI: u8 = 0x04;
const CMD_RDID: u8 = 0x9f;

/// How the commands of a flash region address the part.
#[derive(Clone, Copy)]
enum Addressing {
    /// The opcodes that take as many address bytes as the part's mode says.
    Legacy(SpiMode),
    /// The opcodes that take four in either mode.
    FourByte,
}

impl Addressing {
    const fn read(self) -> u8 {
        match self {
            Self::Legacy(_) => CMD_READ,
            Self::FourByte => 0x13,
        }
    }

    const fn program(self) -> u8 {
        match self {
            Self::Legacy(_) => CMD_PP,
            Self::FourByte => 0x12,
        }
    }

    const fn erase(self) -> u8 {
        match self {
            Self::Legacy(_) => CMD_SE_20,
            Self::FourByte => 0x21,
        }
    }
}

const RPMC_OP1_INC_MC: u8 = 0x02;
const RPMC_OP1_REQ_MC: u8 = 0x03;
const RPMC_EXT_STATUS_BUSY: u8 = 1 << 0;
const RPMC_EXT_STATUS_SUCCESS: u8 = 1 << 7;

const CMD_TIMEOUT_US: u64 = 100_000;
const PROG_TIMEOUT_US: u64 = 100_000;
const ERASE_TIMEOUT_US: u64 = 1_000_000;
const RPMC_TIMEOUT_US: u64 = 200_000;

register_bitfields![u8,
    /// `SPI_CMD_TRIGGER` (SPI100 offset `0x47`, 8 bits).
    CmdTrigger [
        /// Write 1 to execute the command in `SPI_CMD_CODE`.
        EXECUTE OFFSET(7) NUMBITS(1) []
    ]
];

register_structs! {
    /// AMD SPI100 command engine MMIO registers at `SPI_BASE`.
    Regs {
        (0x00 => control: MmioReadWrite<u32, Cntrl0::Register>),
        (0x04 => _reserved0),
        (0x45 => cmd_code: MmioReadWrite<u8>),
        (0x46 => _reserved1),
        (0x47 => cmd_trigger: MmioReadWrite<u8, CmdTrigger::Register>),
        (0x48 => tx_count: MmioReadWrite<u8>),
        (0x49 => _reserved2),
        (0x4b => rx_count: MmioReadWrite<u8>),
        (0x4c => status: MmioReadOnly<u32, Status::Register>),
        (0x50 => _reserved3),
        (0x80 => fifo: [MmioReadWrite<u8>; FIFO_DEPTH]),
        (0xc7 => @END),
    }
}

/// SPI100 SMM error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Busy,
    /// The engine does not allow the command.
    Refused,
    InvalidRange,
    Timeout,
    /// The part does not hold what was programmed, or is not erased.
    Verify,
    RpmcFailed,
}

/// The engine's command registers as the SMI found them. The interrupted
/// code may have staged a command it has not started, or not have read the
/// result of its last one yet.
struct Interrupted {
    cmd_code: u8,
    tx_count: u8,
    rx_count: u8,
    fifo: [u8; FIFO_DEPTH],
}

/// The SPI100 command engine, claimed for the SMM handler. Dropping it
/// gives the interrupted code its registers back, then the claim up.
/// Counter commands do not address a flash region.
pub struct SmmSpi<T: Timer> {
    timer: T,
    interrupted: Interrupted,
    _claim: Claim,
}

/// The same engine bound to one reserved PSP flash region.
pub struct SmmFlash<'a, T: Timer> {
    spi: SmmSpi<T>,
    extent: Extent,
    addressing: Addressing,
    /// Lifts `flash::Flash::lock` for a command. Without it the engine
    /// refuses the writes of a locked part here too.
    held: Option<AllHeld<'a>>,
}

impl<T: Timer> Drop for SmmSpi<T> {
    fn drop(&mut self) {
        let regs = self.regs();
        // A command that timed out still uses them.
        if regs.status.is_set(Status::BUSY) {
            return;
        }
        regs.cmd_code.set(self.interrupted.cmd_code);
        regs.tx_count.set(self.interrupted.tx_count);
        regs.rx_count.set(self.interrupted.rx_count);
        for (register, &byte) in regs.fifo.iter().zip(&self.interrupted.fifo) {
            register.set(byte);
        }
    }
}

impl<T: Timer> SmmSpi<T> {
    /// Claim the engine and check that the part is idle.
    ///
    /// [`Error::Busy`] while a command runs, while the interrupted code or
    /// another controller has the engine, and while the part still erases
    /// or programs (`RDSR` bit 0).
    ///
    /// # Safety
    /// As [`Claim::try_new`].
    pub unsafe fn new(timer: T) -> Result<Self, Error> {
        // SAFETY: the caller's contract.
        let claim = unsafe { Claim::try_new() }.ok_or(Error::Busy)?;
        // SAFETY: as above.
        let regs = unsafe { &*(SPI_BASE as *const Regs) };
        let mut fifo = [0; FIFO_DEPTH];
        for (byte, register) in fifo.iter_mut().zip(&regs.fifo) {
            *byte = register.get();
        }
        let spi = Self {
            timer,
            interrupted: Interrupted {
                cmd_code: regs.cmd_code.get(),
                tx_count: regs.tx_count.get(),
                rx_count: regs.rx_count.get(),
                fifo,
            },
            _claim: claim,
        };
        let mut sr = [0u8; 1];
        spi.xfer(CMD_RDSR, &[], &mut sr)?;
        if sr[0] & 1 != 0 {
            return Err(Error::Busy);
        }
        Ok(spi)
    }

    fn regs(&self) -> &Regs {
        // SAFETY: validated at construction.
        unsafe { &*(SPI_BASE as *const Regs) }
    }

    fn wait_idle(&self) -> Result<(), Error> {
        let regs = self.regs();
        let start = self.timer.timestamp_us();
        loop {
            if !regs.status.is_set(Status::BUSY) {
                return Ok(());
            }
            if self.timer.timestamp_us().wrapping_sub(start) >= CMD_TIMEOUT_US {
                return Err(Error::Timeout);
            }
            self.timer.delay_us(1);
        }
    }

    fn xfer(&self, opcode: u8, tx: &[u8], rx: &mut [u8]) -> Result<(), Error> {
        let total = tx.len().checked_add(rx.len()).ok_or(Error::InvalidRange)?;
        if total > FIFO_DEPTH {
            return Err(Error::InvalidRange);
        }
        self.wait_idle()?;
        let regs = self.regs();
        regs.cmd_code.set(opcode);
        regs.tx_count.set(tx.len() as u8);
        regs.rx_count.set(rx.len() as u8);
        for (i, &b) in tx.iter().enumerate() {
            regs.fifo.get(i).ok_or(Error::InvalidRange)?.set(b);
        }
        // It would not run, and leave the last command's bytes as its result.
        if regs.control.is_set(Cntrl0::ILLEGAL_ACCESS) {
            return Err(Error::Refused);
        }
        regs.cmd_trigger.write(CmdTrigger::EXECUTE::SET);
        self.wait_idle()?;
        for (i, slot) in rx.iter_mut().enumerate() {
            *slot = regs
                .fifo
                .get(tx.len() + i)
                .ok_or(Error::InvalidRange)?
                .get();
        }
        Ok(())
    }

    fn allow(&self, access: FieldValue<u32, Cntrl0::Register>) {
        self.regs()
            .control
            .modify(Cntrl0::BUSY::CLEAR + Cntrl0::BIT16::CLEAR + access);
    }

    /// [`Self::xfer`], for this one command without `flash::Flash::lock`.
    /// No other CPU can use the open engine.
    fn xfer_unlocked(
        &self,
        _: AllHeld<'_>,
        opcode: u8,
        tx: &[u8],
        rx: &mut [u8],
    ) -> Result<(), Error> {
        let locked = !self.regs().control.is_set(Cntrl0::ACCESS_ROM_EN);
        if locked {
            self.allow(Cntrl0::ACCESS_ROM_EN::SET);
        }
        let done = self.xfer(opcode, tx, rx);
        if locked {
            self.allow(Cntrl0::ACCESS_ROM_EN::CLEAR);
        }
        done
    }

    fn wait_wip_clear(&self, timeout_us: u64) -> Result<(), Error> {
        let start = self.timer.timestamp_us();
        loop {
            let mut sr = [0u8; 1];
            self.xfer(CMD_RDSR, &[], &mut sr)?;
            if sr[0] & 1 == 0 {
                return Ok(());
            }
            if self.timer.timestamp_us().wrapping_sub(start) >= timeout_us {
                return Err(Error::Timeout);
            }
            self.timer.delay_us(100);
        }
    }
}

impl<'a, T: Timer> SmmFlash<'a, T> {
    /// Bind the command engine to one complete, addressable set of sectors.
    /// If `flash::Flash::lock` is in effect, writes are [`Error::Refused`].
    ///
    /// # Safety
    /// The extent is reserved for the PSP and the mode matches the flash part.
    pub unsafe fn new(spi: SmmSpi<T>, extent: Extent, mode: SpiMode) -> Result<Self, Error> {
        if !extent.writable_in(mode) {
            return Err(Error::InvalidRange);
        }
        Ok(Self {
            spi,
            extent,
            addressing: Addressing::Legacy(mode),
            held: None,
        })
    }

    /// [`Self::new`] for a part the OS can switch between 3- and 4-byte
    /// addresses, which would move a legacy write elsewhere. Writes in spite
    /// of `flash::Flash::lock`, and gives the engine back the reads the OS can
    /// end ([`super::reads_locked`]).
    ///
    /// # Safety
    /// The extent is reserved for the caller.
    pub unsafe fn in_any_mode(
        spi: SmmSpi<T>,
        extent: Extent,
        held: AllHeld<'a>,
    ) -> Result<Self, Error> {
        spi.allow(Cntrl0::HOST_ACCESS_ROM_EN::SET);
        let mut id = [0u8; 3];
        spi.xfer(CMD_RDID, &[], &mut id)?;
        // The JEDEC capacity. Up to 16 MiB there is no 4-byte mode.
        let (mode, addressing) = match id[2] {
            0x10..=0x18 => (SpiMode::Addr3Byte, Addressing::Legacy(SpiMode::Addr3Byte)),
            0x19..=0x21 => (SpiMode::Addr4Byte, Addressing::FourByte),
            _ => return Err(Error::InvalidRange),
        };
        // SAFETY: the caller's contract; the opcodes fit the mode.
        let flash = unsafe { Self::new(spi, extent, mode) }?;
        Ok(Self {
            addressing,
            held: Some(held),
            ..flash
        })
    }

    /// A command the lock refuses.
    fn xfer(&self, opcode: u8, tx: &[u8], rx: &mut [u8]) -> Result<(), Error> {
        match self.held {
            Some(held) => self.spi.xfer_unlocked(held, opcode, tx, rx),
            None => self.spi.xfer(opcode, tx, rx),
        }
    }

    /// Enable and run one write.
    fn write(&self, opcode: u8, tx: &[u8], timeout_us: u64) -> Result<(), Error> {
        self.xfer(CMD_WREN, &[], &mut [])?;
        let done = self
            .spi
            .xfer(opcode, tx, &mut [])
            .and_then(|()| self.spi.wait_wip_clear(timeout_us));
        // The enable must not outlive a write the part ignored. After a
        // timeout the engine or the part takes no further command.
        if done != Err(Error::Timeout) {
            self.spi.xfer(CMD_WRDI, &[], &mut [])?;
        }
        done
    }

    fn encode_addr(&self, addr: u32, buf: &mut [u8; 4]) -> usize {
        let [a, b, c, d] = addr.to_be_bytes();
        match self.addressing {
            Addressing::Legacy(SpiMode::Addr3Byte) => {
                *buf = [b, c, d, 0];
                3
            }
            Addressing::Legacy(SpiMode::Addr4Byte) | Addressing::FourByte => {
                *buf = [a, b, c, d];
                4
            }
        }
    }

    /// Read `buf.len()` bytes starting at region-relative `rel`.
    pub fn read(&self, rel: u32, buf: &mut [u8]) -> Result<(), Error> {
        let base = self
            .extent
            .address(rel, buf.len())
            .map_err(|_| Error::InvalidRange)?;
        let mut done = 0usize;
        while done < buf.len() {
            let chunk = (buf.len() - done).min(MAX_READ_CHUNK);
            let mut addr_buf = [0u8; 4];
            let addr_len = self.encode_addr(base + done as u32, &mut addr_buf);
            let tx = addr_buf.get(..addr_len).ok_or(Error::InvalidRange)?;
            let rx = buf.get_mut(done..done + chunk).ok_or(Error::InvalidRange)?;
            // The lock refuses these reads too.
            self.xfer(self.addressing.read(), tx, rx)?;
            done += chunk;
        }
        Ok(())
    }

    /// Whether `holds` for each of the `len` bytes from region-relative
    /// `rel`, given with their offset from there.
    fn verify(&self, rel: u32, len: usize, holds: impl Fn(usize, u8) -> bool) -> Result<(), Error> {
        let mut buf = [0u8; MAX_READ_CHUNK];
        for start in (0..len).step_by(MAX_READ_CHUNK) {
            let read = buf
                .get_mut(..MAX_READ_CHUNK.min(len - start))
                .ok_or(Error::InvalidRange)?;
            self.read(rel + start as u32, read)?;
            if !(start..)
                .zip(read.iter())
                .all(|(at, &byte)| holds(at, byte))
            {
                return Err(Error::Verify);
            }
        }
        Ok(())
    }

    /// Program `data` starting at region-relative `rel`, respecting 256-byte
    /// pages. A part that ignored it (a protected block) is an error: every
    /// bit `data` clears has to read 0. A bit it leaves set may have been
    /// cleared before, since programming cannot set one.
    pub fn program(&self, rel: u32, data: &[u8]) -> Result<(), Error> {
        let base = self
            .extent
            .address(rel, data.len())
            .map_err(|_| Error::InvalidRange)?;
        let mut done = 0usize;
        while done < data.len() {
            let at = base + done as u32;
            let page_rem = PAGE_SIZE - (at as usize % PAGE_SIZE);
            let chunk = (data.len() - done).min(PROGRAM_CHUNK).min(page_rem);
            let mut tx = [0u8; 4 + PROGRAM_CHUNK];
            let mut addr_buf = [0u8; 4];
            let addr_len = self.encode_addr(at, &mut addr_buf);
            for (dst, &src) in tx.iter_mut().zip(addr_buf.iter()).take(addr_len) {
                *dst = src;
            }
            let src_slice = data.get(done..done + chunk).ok_or(Error::InvalidRange)?;
            for (dst, &src) in tx.iter_mut().skip(addr_len).zip(src_slice.iter()) {
                *dst = src;
            }
            let tx_slice = tx.get(..addr_len + chunk).ok_or(Error::InvalidRange)?;
            self.write(self.addressing.program(), tx_slice, PROG_TIMEOUT_US)?;
            done += chunk;
        }
        self.verify(rel, data.len(), |at, byte| {
            data.get(at).is_some_and(|&written| byte & !written == 0)
        })
    }

    /// Erase `length` bytes (4 KiB aligned) starting at region-relative
    /// `rel`, and check that they are.
    pub fn erase(&self, rel: u32, length: u32) -> Result<(), Error> {
        let base = self
            .extent
            .address(rel, length as usize)
            .map_err(|_| Error::InvalidRange)?;
        if !base.is_multiple_of(ERASE_SIZE) || !length.is_multiple_of(ERASE_SIZE) {
            return Err(Error::InvalidRange);
        }
        let mut off = 0u32;
        while off < length {
            let mut addr_buf = [0u8; 4];
            let addr_len = self.encode_addr(base + off, &mut addr_buf);
            let tx = addr_buf.get(..addr_len).ok_or(Error::InvalidRange)?;
            self.write(self.addressing.erase(), tx, ERASE_TIMEOUT_US)?;
            off += ERASE_SIZE;
        }
        self.verify(rel, length as usize, |_, byte| byte == 0xff)
    }
}

impl<T: Timer> SmmSpi<T> {
    fn wait_rpmc_ready(&self, part: Rpmc) -> Result<(), Error> {
        if part.busy == RpmcBusy::StatusRegister {
            return self.wait_wip_clear(RPMC_TIMEOUT_US);
        }
        let start = self.timer.timestamp_us();
        loop {
            let mut status = [0u8; 1];
            self.xfer(part.op2, &[0x00], &mut status)?;
            if status[0] & RPMC_EXT_STATUS_BUSY == 0 {
                return Ok(());
            }
            if self.timer.timestamp_us().wrapping_sub(start) >= RPMC_TIMEOUT_US {
                return Err(Error::Timeout);
            }
            self.timer.delay_us(100);
        }
    }

    /// [`Error::Busy`] while the part still runs an earlier counter command,
    /// one that timed out: [`Self::new`] sees only the status register.
    fn rpmc_idle(&self, part: Rpmc) -> Result<(), Error> {
        if part.busy == RpmcBusy::ExtendedStatus {
            let mut status = [0u8; 1];
            self.xfer(part.op2, &[0x00], &mut status)?;
            if status[0] & RPMC_EXT_STATUS_BUSY != 0 {
                return Err(Error::Busy);
            }
        }
        Ok(())
    }

    /// Increment an RPMC monotonic counter (P2C `0x88`).
    pub fn rpmc_increment(
        &self,
        part: Rpmc,
        counter_addr: u8,
        counter_data: &[u8; 4],
        signature: &[u8; 32],
    ) -> Result<(), Error> {
        if counter_addr >= part.counters {
            return Err(Error::InvalidRange);
        }
        self.rpmc_idle(part)?;
        let mut tx = [0u8; 3 + 4 + 32];
        tx[0] = RPMC_OP1_INC_MC;
        tx[1] = counter_addr;
        tx[2] = 0x00;
        for (dst, &src) in tx.iter_mut().skip(3).zip(counter_data.iter()) {
            *dst = src;
        }
        for (dst, &src) in tx.iter_mut().skip(7).zip(signature.iter()) {
            *dst = src;
        }
        self.xfer(part.op1, &tx, &mut [])?;
        self.wait_rpmc_ready(part)?;
        let mut status = [0u8; 1];
        self.xfer(part.op2, &[0x00], &mut status)?;
        if status[0] & RPMC_EXT_STATUS_SUCCESS == 0 {
            return Err(Error::RpmcFailed);
        }
        Ok(())
    }

    /// Request an RPMC monotonic counter value and signature (P2C `0x89`).
    pub fn rpmc_request(
        &self,
        part: Rpmc,
        counter_addr: u8,
        tag: &[u8; 12],
        signature: &[u8; 32],
        out_counter: &mut [u8; 4],
        out_signature: &mut [u8; 32],
    ) -> Result<(), Error> {
        if counter_addr >= part.counters {
            return Err(Error::InvalidRange);
        }
        self.rpmc_idle(part)?;
        let mut tx = [0u8; 3 + 12 + 32];
        tx[0] = RPMC_OP1_REQ_MC;
        tx[1] = counter_addr;
        tx[2] = 0x00;
        for (dst, &src) in tx.iter_mut().skip(3).zip(tag.iter()) {
            *dst = src;
        }
        for (dst, &src) in tx.iter_mut().skip(15).zip(signature.iter()) {
            *dst = src;
        }
        self.xfer(part.op1, &tx, &mut [])?;
        self.wait_rpmc_ready(part)?;
        let mut rx = [0u8; 1 + 12 + 4 + 32];
        self.xfer(part.op2, &[0x00], &mut rx)?;
        if rx[0] & RPMC_EXT_STATUS_SUCCESS == 0 {
            return Err(Error::RpmcFailed);
        }
        for (dst, &src) in out_counter.iter_mut().zip(rx.iter().skip(13)) {
            *dst = src;
        }
        for (dst, &src) in out_signature.iter_mut().zip(rx.iter().skip(17)) {
            *dst = src;
        }
        Ok(())
    }
}
