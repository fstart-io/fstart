// SPDX-License-Identifier: MIT OR Apache-2.0
//! Panic-free AMD SPI100 command engine for SMM P2C SPI NV (`0x83..=0x86`).
//!
//! Uses only the SPI100 FIFO registers at [`super::SPI_BASE`] with no `rflasher`
//! or panicking slice indexing so the SMM handler links panic-free.

use fstart_core::{
    mmio::{MmioReadOnly, MmioReadWrite},
    services::timer::Timer,
};
use tock_registers::{
    interfaces::{Readable, Writeable},
    register_bitfields, register_structs,
};

use super::{MiscCntrl, RpmcCaps, SPI_BASE, Status};

/// 4 KiB sector size (`SE_20`).
pub const ERASE_SIZE: u32 = 0x1000;
const PAGE_SIZE: usize = 256;
const FIFO_DEPTH: usize = 71;
const MAX_READ_CHUNK: usize = 64;
const MAX_PROG_CHUNK: usize = 64;

const CMD_WREN: u8 = 0x06;
const CMD_RDSR: u8 = 0x05;
const CMD_READ: u8 = 0x03;
const CMD_PP: u8 = 0x02;
const CMD_SE_20: u8 = 0x20;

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
        (0x00 => _reserved0),
        (0x45 => cmd_code: MmioReadWrite<u8>),
        (0x46 => _reserved1),
        (0x47 => cmd_trigger: MmioReadWrite<u8, CmdTrigger::Register>),
        (0x48 => tx_count: MmioReadWrite<u8>),
        (0x49 => _reserved2),
        (0x4b => rx_count: MmioReadWrite<u8>),
        (0x4c => status: MmioReadOnly<u32, Status::Register>),
        (0x50 => _reserved3),
        (0x80 => fifo: [MmioReadWrite<u8>; FIFO_DEPTH]),
        (0xc7 => _reserved4),
        (0xfc => misc_cntrl: MmioReadWrite<u16, MiscCntrl::Register>),
        (0xfe => @END),
    }
}

/// SPI100 SMM error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Busy,
    InvalidRange,
    Timeout,
    RpmcFailed,
}

/// Panic-free bounded SPI100 flash region accessor for SMM.
pub struct SmmFlash<T: Timer> {
    offset: u32,
    size: u32,
    addr_4byte: bool,
    timer: T,
}

impl<T: Timer> SmmFlash<T> {
    /// Returns true when SPI100 or another coprocessor holds the SPI bus.
    ///
    /// # Safety
    /// The FCH must decode SPI100 at [`SPI_BASE`].
    pub unsafe fn controller_busy() -> bool {
        // SAFETY: caller guarantees SPI100 is decoded at `SPI_BASE`.
        let regs = unsafe { &*(SPI_BASE as *const Regs) };
        regs.status.is_set(Status::BUSY)
            || regs.misc_cntrl.is_set(MiscCntrl::BIOS_LOCKED)
            || regs.misc_cntrl.is_set(MiscCntrl::HBIOS_OWNS)
            || regs.misc_cntrl.is_set(MiscCntrl::PSP_OWNS)
            || regs.misc_cntrl.is_set(MiscCntrl::HFP_OWNS)
    }

    /// Bind a 4 KiB-aligned reserved flash extent `[offset, offset + size)`.
    ///
    /// Returns [`Error::Busy`] when the controller, a hardware semaphore
    /// (including `HBIOS_OWNS` held by normal-mode `Flash`), or the flash
    /// chip's own write-in-progress bit (`RDSR` bit 0) is active.
    ///
    /// # Safety
    /// The FCH decodes SPI100 at [`SPI_BASE`], SMM owns all CPUs, and `offset..offset+size`
    /// is a reserved PSP NV extent.
    pub unsafe fn new(timer: T, offset: u32, size: u32, addr_4byte: bool) -> Result<Self, Error> {
        if size == 0
            || offset.checked_add(size).is_none()
            || !offset.is_multiple_of(ERASE_SIZE)
            || !size.is_multiple_of(ERASE_SIZE)
        {
            return Err(Error::InvalidRange);
        }
        // SAFETY: caller guarantees SPI100 is decoded at `SPI_BASE`.
        if unsafe { Self::controller_busy() } {
            return Err(Error::Busy);
        }
        let flash = Self {
            offset,
            size,
            addr_4byte,
            timer,
        };
        let mut sr = [0u8; 1];
        flash.xfer(CMD_RDSR, &[], &mut sr)?;
        if sr[0] & 1 != 0 {
            return Err(Error::Busy);
        }
        Ok(flash)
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

    fn encode_addr(&self, addr: u32, buf: &mut [u8; 4]) -> usize {
        if self.addr_4byte {
            *buf = addr.to_be_bytes();
            4
        } else {
            let b = addr.to_be_bytes();
            buf[0] = b[1];
            buf[1] = b[2];
            buf[2] = b[3];
            3
        }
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

    fn checked_addr(&self, rel: u32, len: usize) -> Result<u32, Error> {
        let len = u32::try_from(len).map_err(|_| Error::InvalidRange)?;
        let end = rel.checked_add(len).ok_or(Error::InvalidRange)?;
        if end > self.size {
            return Err(Error::InvalidRange);
        }
        self.offset.checked_add(rel).ok_or(Error::InvalidRange)
    }

    /// Read `buf.len()` bytes starting at region-relative `rel`.
    pub fn read(&self, rel: u32, buf: &mut [u8]) -> Result<(), Error> {
        let base = self.checked_addr(rel, buf.len())?;
        let mut done = 0usize;
        while done < buf.len() {
            let chunk = (buf.len() - done).min(MAX_READ_CHUNK);
            let mut addr_buf = [0u8; 4];
            let addr_len = self.encode_addr(base + done as u32, &mut addr_buf);
            let tx = addr_buf.get(..addr_len).ok_or(Error::InvalidRange)?;
            let rx = buf.get_mut(done..done + chunk).ok_or(Error::InvalidRange)?;
            self.xfer(CMD_READ, tx, rx)?;
            done += chunk;
        }
        Ok(())
    }

    /// Program `data` starting at region-relative `rel`, respecting 256-byte pages.
    pub fn program(&self, rel: u32, data: &[u8]) -> Result<(), Error> {
        let base = self.checked_addr(rel, data.len())?;
        let mut done = 0usize;
        while done < data.len() {
            let at = base + done as u32;
            let page_rem = PAGE_SIZE - (at as usize % PAGE_SIZE);
            let chunk = (data.len() - done).min(MAX_PROG_CHUNK).min(page_rem);
            let mut tx = [0u8; 4 + MAX_PROG_CHUNK];
            let mut addr_buf = [0u8; 4];
            let addr_len = self.encode_addr(at, &mut addr_buf);
            for (dst, &src) in tx.iter_mut().zip(addr_buf.iter()).take(addr_len) {
                *dst = src;
            }
            let src_slice = data.get(done..done + chunk).ok_or(Error::InvalidRange)?;
            for (dst, &src) in tx.iter_mut().skip(addr_len).zip(src_slice.iter()) {
                *dst = src;
            }
            self.xfer(CMD_WREN, &[], &mut [])?;
            let tx_slice = tx.get(..addr_len + chunk).ok_or(Error::InvalidRange)?;
            self.xfer(CMD_PP, tx_slice, &mut [])?;
            self.wait_wip_clear(PROG_TIMEOUT_US)?;
            done += chunk;
        }
        Ok(())
    }

    /// Erase `length` bytes (4 KiB aligned) starting at region-relative `rel`.
    pub fn erase(&self, rel: u32, length: u32) -> Result<(), Error> {
        let base = self.checked_addr(rel, length as usize)?;
        if !base.is_multiple_of(ERASE_SIZE) || !length.is_multiple_of(ERASE_SIZE) {
            return Err(Error::InvalidRange);
        }
        let mut off = 0u32;
        while off < length {
            let mut addr_buf = [0u8; 4];
            let addr_len = self.encode_addr(base + off, &mut addr_buf);
            let tx = addr_buf.get(..addr_len).ok_or(Error::InvalidRange)?;
            self.xfer(CMD_WREN, &[], &mut [])?;
            self.xfer(CMD_SE_20, tx, &mut [])?;
            self.wait_wip_clear(ERASE_TIMEOUT_US)?;
            off += ERASE_SIZE;
        }
        Ok(())
    }

    fn wait_rpmc_ready(&self, caps: RpmcCaps) -> Result<(), Error> {
        if caps.poll_op2 == 0 {
            return self.wait_wip_clear(RPMC_TIMEOUT_US);
        }
        let start = self.timer.timestamp_us();
        loop {
            let mut status = [0u8; 1];
            self.xfer(caps.op2, &[0x00], &mut status)?;
            if status[0] & RPMC_EXT_STATUS_BUSY == 0 {
                return Ok(());
            }
            if self.timer.timestamp_us().wrapping_sub(start) >= RPMC_TIMEOUT_US {
                return Err(Error::Timeout);
            }
            self.timer.delay_us(100);
        }
    }

    /// Increment an RPMC monotonic counter (P2C `0x88`).
    pub fn rpmc_increment(
        &self,
        caps: RpmcCaps,
        counter_addr: u8,
        counter_data: &[u8; 4],
        signature: &[u8; 32],
    ) -> Result<(), Error> {
        if !caps.is_supported() || counter_addr >= caps.num_counters {
            return Err(Error::InvalidRange);
        }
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
        self.xfer(caps.op1, &tx, &mut [])?;
        self.wait_rpmc_ready(caps)?;
        let mut status = [0u8; 1];
        self.xfer(caps.op2, &[0x00], &mut status)?;
        if status[0] & RPMC_EXT_STATUS_SUCCESS == 0 {
            return Err(Error::RpmcFailed);
        }
        Ok(())
    }

    /// Request an RPMC monotonic counter value and signature (P2C `0x89`).
    pub fn rpmc_request(
        &self,
        caps: RpmcCaps,
        counter_addr: u8,
        tag: &[u8; 12],
        signature: &[u8; 32],
        out_counter: &mut [u8; 4],
        out_signature: &mut [u8; 32],
    ) -> Result<(), Error> {
        if !caps.is_supported() || counter_addr >= caps.num_counters {
            return Err(Error::InvalidRange);
        }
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
        self.xfer(caps.op1, &tx, &mut [])?;
        self.wait_rpmc_ready(caps)?;
        let mut rx = [0u8; 1 + 12 + 4 + 32];
        self.xfer(caps.op2, &[0x00], &mut rx)?;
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
