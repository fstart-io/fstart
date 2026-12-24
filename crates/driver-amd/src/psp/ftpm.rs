// SPDX-License-Identifier: MIT OR Apache-2.0
//! AMD PSP firmware TPM (fTPM) Command Response Buffer (CRB) setup.
//!
//! The PSP exposes a CRB register block `0xA0` bytes before the C2P mailbox
//! (`PSP_BAR + 0x104D0`, control area at `+0x40` = `PSP_BAR + 0x10510`) backed
//! by two 16 KiB DRAM command/response buffers in reserved memory. ACPI
//! advertises it with `TPM2` Start Method 2 (`AcpiStart`) and a `MSFT0101`
//! device whose `_CRS` covers the DRAM buffers and whose `_DSM`
//! (`6bbf6cab-5463-4714-b7cd-f0203c0368d4`) returns success for function 1.

use core::sync::atomic::{Ordering, fence};

use fstart_core::services::timer::Timer;
use fstart_driver_tpm::{
    Error, HEADER_SIZE, TpmResponseHeader, Transport,
    crb::{CONTROL_AREA_OFFSET, ControlArea, CtrlStart, CtrlSts},
};
use tock_registers::interfaces::{Readable, Writeable};
use zerocopy::FromBytes;
use zeroize::Zeroize;

use super::{C2pTransport, PspError, Session, command::QueryCaps, mailbox::C2P_MMIO_OFFSET};

/// Offset of the fTPM CRB register block from the PSP BAR (`0x10570 - 0xA0`).
/// Its control area, the ACPI `TPM2` control area, is where a CRB
/// locality has it ([`CONTROL_AREA_OFFSET`]).
pub const MMIO_OFFSET: u64 = C2P_MMIO_OFFSET - 0xA0;

/// Size of each DRAM buffer (command and response): 16 KiB.
pub const BUFFER_SIZE: usize = 4 * 4096;

/// `QueryCaps` (0x05) capability bits.
pub const CAP_TPM_SUPPORTED: u32 = 1 << 0;
pub const CAP_REQ_FACTORY_RESET: u32 = 1 << 1;
pub const CAP_NEED_RECOVER: u32 = 1 << 2;

/// Initialization failures for the PSP fTPM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitError {
    /// PSP `QueryCaps` (0x05) mailbox call failed.
    Mailbox(PspError),
    /// Supplied DRAM buffer is smaller than `2 * BUFFER_SIZE` or does not end below 4 GiB.
    Buffer,
    /// PSP CRB registers did not retain the programmed buffer descriptors.
    RegisterMismatch,
}

/// Where the fTPM's registers and buffers are, for ACPI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resources {
    /// The CRB control area (ACPI `TPM2` control address).
    pub control_area: u64,
    /// The DRAM command buffer.
    pub cmd_addr: u32,
    /// The DRAM response buffer.
    pub rsp_addr: u32,
    /// The size of each buffer in bytes.
    pub buf_size: u32,
}

/// The PSP's fTPM, with the DRAM buffers it exchanges commands through.
/// They are the driver's between commands and the PSP's while `START` is
/// set; no command's bytes stay in them, since the OS gets them.
pub struct Ftpm<T: Timer> {
    cmd: &'static mut [u8],
    rsp: &'static mut [u8],
    resources: Resources,
    timer: T,
}

impl<T: Timer> Ftpm<T> {
    /// Query the PSP for fTPM support (`QueryCaps`, 0x05) and, if supported,
    /// bind `buf` (`2 * BUFFER_SIZE` bytes in reserved DMA memory below 4 GiB)
    /// as the CRB command and response buffers.
    ///
    /// `Ok(None)` when the PSP has no fTPM. A PSP that refuses the query
    /// leaves `psp` usable.
    ///
    /// # Safety
    /// `psp_bar` must be the mapped PSP MMIO BAR for die 0, and no other
    /// driver may access `psp_bar + MMIO_OFFSET` concurrently.
    pub unsafe fn init<P: C2pTransport>(
        psp_bar: u64,
        psp: &mut Session<P>,
        timer: T,
        buf: &'static mut [u8],
    ) -> Result<Option<Self>, InitError> {
        let reply = psp
            .send_optional(&timer, QueryCaps::default())
            .map_err(InitError::Mailbox)?;
        let caps = reply.request.capabilities;
        if caps & CAP_REQ_FACTORY_RESET != 0 {
            fstart_log::warn!("psp: fTPM requests factory reset (PSP_NVRAM)");
        }
        if caps & CAP_NEED_RECOVER != 0 {
            fstart_log::warn!("psp: fTPM driver needs recovery");
        }
        if caps & CAP_TPM_SUPPORTED == 0 {
            return Ok(None);
        }

        // SAFETY: caller guarantees `psp_bar` is the mapped PSP BAR.
        unsafe { Self::bind(psp_bar + MMIO_OFFSET, timer, buf) }.map(Some)
    }

    /// Program the CRB command/response buffer registers at `base` and verify
    /// readback.
    ///
    /// # Safety
    /// `base` must point to a valid PSP fTPM CRB register block.
    unsafe fn bind(base: u64, timer: T, buf: &'static mut [u8]) -> Result<Self, InitError> {
        let buf = buf.get_mut(..2 * BUFFER_SIZE).ok_or(InitError::Buffer)?;
        let start = buf.as_ptr() as u64;
        if start + buf.len() as u64 > 1 << 32 {
            return Err(InitError::Buffer);
        }
        buf.fill(0);
        let (cmd, rsp) = buf.split_at_mut(BUFFER_SIZE);
        let resources = Resources {
            control_area: base + CONTROL_AREA_OFFSET as u64,
            // Both end below 4 GiB.
            cmd_addr: start as u32,
            rsp_addr: start as u32 + BUFFER_SIZE as u32,
            buf_size: BUFFER_SIZE as u32,
        };
        fence(Ordering::SeqCst);

        // SAFETY: `base` is the PSP fTPM CRB register block.
        let regs = unsafe { &*(resources.control_area as *const ControlArea) };
        let buffers = [
            (&regs.cmd_size, resources.buf_size),
            (&regs.cmd_laddr, resources.cmd_addr),
            (&regs.cmd_haddr, 0),
            (&regs.rsp_size, resources.buf_size),
            (&regs.rsp_laddr, resources.rsp_addr),
            (&regs.rsp_haddr, 0),
        ];
        for (register, value) in &buffers {
            register.set(*value);
        }
        if buffers
            .iter()
            .any(|(register, value)| register.get() != *value)
        {
            return Err(InitError::RegisterMismatch);
        }
        Ok(Self {
            cmd,
            rsp,
            resources,
            timer,
        })
    }

    /// Where its registers and buffers are.
    pub const fn resources(&self) -> Resources {
        self.resources
    }

    fn regs(&self) -> &'static ControlArea {
        // SAFETY: `bind` got its buffer addresses back from this block.
        unsafe { &*(self.resources.control_area as *const ControlArea) }
    }

    /// The response the PSP left for a completed command.
    fn response(&self, response: &mut [u8]) -> Result<usize, Error> {
        // The TPM reports a command it could not process.
        if self.regs().sts.is_set(CtrlSts::TPM_STS) {
            return Err(Error::Protocol);
        }
        let (header, _) =
            TpmResponseHeader::read_from_prefix(self.rsp).map_err(|_| Error::Response)?;
        let len = header.size.get() as usize;
        let from = self.rsp.get(..len).ok_or(Error::Response)?;
        let to = response.get_mut(..len).ok_or(Error::Response)?;
        if len < HEADER_SIZE {
            return Err(Error::Response);
        }
        to.copy_from_slice(from);
        Ok(len)
    }
}

impl<T: Timer> Transport for Ftpm<T> {
    fn transmit(&mut self, command: &[u8], response: &mut [u8]) -> Result<usize, Error> {
        const TIMEOUT_US: u64 = 3_500_000;

        let regs = self.regs();
        // The PSP still has the buffers after a command that timed out.
        if regs.start.is_set(CtrlStart::START) {
            return Err(Error::Timeout);
        }
        self.cmd
            .get_mut(..command.len())
            .ok_or(Error::Protocol)?
            .copy_from_slice(command);
        regs.rsp_size.set(self.resources.buf_size);
        fence(Ordering::SeqCst);
        regs.start.write(CtrlStart::START::SET);

        fstart_core::services::timer::poll_until(&self.timer, TIMEOUT_US, || {
            (!regs.start.is_set(CtrlStart::START)).then_some(())
        })
        .ok_or(Error::Timeout)?;
        fence(Ordering::SeqCst);
        let result = self.response(response);
        // A command may carry an authorization value, a response secrets.
        // All of both: one that timed out left its own bytes there.
        self.cmd.zeroize();
        self.rsp.zeroize();
        result
    }

    fn wait_ms(&mut self, ms: u32) {
        self.timer.delay_ms(ms.into());
    }
}
