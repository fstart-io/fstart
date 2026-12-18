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

use fstart_core::{
    mmio::{MmioReadOnly, MmioReadWrite},
    services::timer::Timer,
};
use tock_registers::{
    interfaces::{Readable, Writeable},
    register_bitfields, register_structs,
};

use super::{C2pTransport, PspError, Session, command::QueryCaps, mailbox::C2P_MMIO_OFFSET};

/// Offset of the fTPM CRB register block from the PSP BAR (`0x10570 - 0xA0`).
pub const MMIO_OFFSET: u64 = C2P_MMIO_OFFSET - 0xA0;

/// Offset of the CRB control area from the fTPM base (ACPI `TPM2` control area).
pub const CONTROL_AREA_OFFSET: u64 = 0x40;

/// Size of each DRAM buffer (command and response): 16 KiB.
pub const BUFFER_SIZE: usize = 4 * 4096;

/// `QueryCaps` (0x05) capability bits.
pub const CAP_TPM_SUPPORTED: u32 = 1 << 0;
pub const CAP_REQ_FACTORY_RESET: u32 = 1 << 1;
pub const CAP_NEED_RECOVER: u32 = 1 << 2;

register_bitfields![u32,
    /// `CRB_CTRL_STS`, fTPM offset `0x44` (32 bits).
    pub CtrlSts [
        /// Command processing failed.
        ERROR OFFSET(0) NUMBITS(1) []
    ],
    /// `CRB_CTRL_START`, fTPM offset `0x4C` (32 bits).
    pub CtrlStart [
        /// Set to 1 to submit a command; PSP clears it when the response is ready.
        START OFFSET(0) NUMBITS(1) []
    ]
];

register_structs! {
    /// PSP fTPM CRB MMIO register block at `PSP_BAR + MMIO_OFFSET`.
    pub Regs {
        (0x000 => _reserved0),
        (0x044 => pub ctrl_sts: MmioReadOnly<u32, CtrlSts::Register>),
        (0x048 => _reserved1),
        (0x04C => pub ctrl_start: MmioReadWrite<u32, CtrlStart::Register>),
        (0x050 => _reserved2),
        (0x058 => pub cmd_size: MmioReadWrite<u32>),
        (0x05C => pub cmd_laddr: MmioReadWrite<u32>),
        (0x060 => pub cmd_haddr: MmioReadWrite<u32>),
        (0x064 => pub rsp_size: MmioReadWrite<u32>),
        (0x068 => pub rsp_laddr: MmioReadWrite<u32>),
        (0x06C => pub rsp_haddr: MmioReadWrite<u32>),
        (0x070 => @END),
    }
}

/// Initialization failures for the PSP fTPM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitError {
    /// PSP `QueryCaps` (0x05) mailbox call failed.
    Mailbox(PspError),
    /// Supplied DRAM buffer is smaller than `2 * BUFFER_SIZE` or lies above 4 GiB.
    Buffer,
    /// PSP CRB registers did not retain the programmed buffer descriptors.
    RegisterMismatch,
}

/// An initialized AMD PSP fTPM CRB descriptor for ACPI handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ftpm {
    base: u64,
    cmd_addr: u32,
    rsp_addr: u32,
    buf_size: u32,
}

impl Ftpm {
    /// Query the PSP for fTPM support (`QueryCaps`, 0x05) and, if supported,
    /// bind `buf` (`2 * BUFFER_SIZE` bytes in reserved DMA memory below 4 GiB)
    /// as the CRB command and response buffers.
    ///
    /// Returns `Ok(None)` when the PSP reports fTPM is unsupported.
    ///
    /// # Safety
    /// `psp_bar` must be the mapped PSP MMIO BAR for die 0, and no other
    /// driver may access `psp_bar + MMIO_OFFSET` concurrently.
    pub unsafe fn init<T: C2pTransport>(
        psp_bar: u64,
        psp: &mut Session<T>,
        timer: &impl Timer,
        buf: &'static mut [u8],
    ) -> Result<Option<Self>, InitError> {
        let reply = psp
            .send(timer, QueryCaps::default())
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
        unsafe { Self::bind_buffers(psp_bar + MMIO_OFFSET, buf) }.map(Some)
    }

    /// Program the CRB command/response buffer registers at `base` and verify
    /// readback.
    ///
    /// # Safety
    /// `base` must point to a valid PSP fTPM CRB register block.
    unsafe fn bind_buffers(base: u64, buf: &'static mut [u8]) -> Result<Self, InitError> {
        if buf.len() < 2 * BUFFER_SIZE {
            return Err(InitError::Buffer);
        }
        let cmd_pa = buf.as_mut_ptr() as u64;
        let rsp_pa = cmd_pa
            .checked_add(BUFFER_SIZE as u64)
            .ok_or(InitError::Buffer)?;
        let cmd_addr = u32::try_from(cmd_pa).map_err(|_| InitError::Buffer)?;
        let rsp_addr = u32::try_from(rsp_pa).map_err(|_| InitError::Buffer)?;
        let size = BUFFER_SIZE as u32;

        buf[..2 * BUFFER_SIZE].fill(0);
        fence(Ordering::SeqCst);

        // SAFETY: `base` is the PSP fTPM CRB register block.
        let regs = unsafe { &*(base as *const Regs) };
        regs.cmd_size.set(size);
        regs.cmd_laddr.set(cmd_addr);
        regs.cmd_haddr.set(0);
        regs.rsp_size.set(size);
        regs.rsp_laddr.set(rsp_addr);
        regs.rsp_haddr.set(0);

        let rb_cmd_size = regs.cmd_size.get();
        let rb_rsp_size = regs.rsp_size.get();
        let rb_cmd_addr = (u64::from(regs.cmd_haddr.get()) << 32) | u64::from(regs.cmd_laddr.get());
        let rb_rsp_addr = (u64::from(regs.rsp_haddr.get()) << 32) | u64::from(regs.rsp_laddr.get());

        if rb_cmd_size == 0
            || rb_rsp_size == 0
            || rb_cmd_size == u32::MAX
            || rb_rsp_size == u32::MAX
            || rb_cmd_addr != cmd_pa
            || rb_rsp_addr != rsp_pa
        {
            return Err(InitError::RegisterMismatch);
        }

        Ok(Self {
            base,
            cmd_addr,
            rsp_addr,
            buf_size: rb_cmd_size.min(rb_rsp_size).min(size),
        })
    }

    /// Physical address of the CRB control area (ACPI `TPM2` control address).
    pub const fn control_area(&self) -> u64 {
        self.base + CONTROL_AREA_OFFSET
    }

    /// Physical address of the DRAM command buffer.
    pub const fn cmd_addr(&self) -> u32 {
        self.cmd_addr
    }

    /// Size in bytes of the DRAM command buffer.
    pub const fn cmd_size(&self) -> u32 {
        self.buf_size
    }

    /// Physical address of the DRAM response buffer.
    pub const fn rsp_addr(&self) -> u32 {
        self.rsp_addr
    }

    /// Size in bytes of the DRAM response buffer.
    pub const fn rsp_size(&self) -> u32 {
        self.buf_size
    }

    /// Transmit one TPM 2.0 command over the initialized PSP CRB interface and
    /// copy the response into `response`, returning its validated length.
    ///
    /// Returns `None` on invalid command/response length, CRB busy/timeout, or
    /// hardware error (`CTRL_STS.ERROR`).
    pub fn transmit(
        &self,
        timer: &impl Timer,
        command: &[u8],
        response: &mut [u8],
    ) -> Option<usize> {
        const HEADER_LEN: usize = 10;
        const TIMEOUT_US: u64 = 3_500_000;

        if command.len() < HEADER_LEN || command.len() > self.buf_size as usize {
            return None;
        }
        // SAFETY: `self.base` and the bound DMA command/response buffers were
        // validated during `Ftpm::init` and remain exclusively owned by firmware.
        let regs = unsafe { &*(self.base as *const Regs) };
        if regs.ctrl_start.is_set(CtrlStart::START) {
            return None;
        }
        // SAFETY: `cmd_addr` and `rsp_addr` point to `buf_size >= 16 KiB` DRAM.
        unsafe {
            core::ptr::copy_nonoverlapping(
                command.as_ptr(),
                self.cmd_addr as *mut u8,
                command.len(),
            );
            core::ptr::write_bytes(self.rsp_addr as *mut u8, 0, HEADER_LEN);
        }
        fence(Ordering::SeqCst);
        regs.rsp_size.set(self.buf_size);
        regs.ctrl_start.write(CtrlStart::START::SET);

        fstart_core::services::timer::poll_until(timer, TIMEOUT_US, || {
            (!regs.ctrl_start.is_set(CtrlStart::START)).then_some(())
        })?;
        if regs.ctrl_sts.is_set(CtrlSts::ERROR) {
            return None;
        }
        fence(Ordering::SeqCst);
        let mut header = [0u8; HEADER_LEN];
        // SAFETY: `rsp_addr` points to `buf_size >= HEADER_LEN` bytes of DRAM.
        unsafe {
            core::ptr::copy_nonoverlapping(
                self.rsp_addr as *const u8,
                header.as_mut_ptr(),
                HEADER_LEN,
            );
        }
        let rsp_len = u32::from_be_bytes([header[2], header[3], header[4], header[5]]) as usize;
        if rsp_len < HEADER_LEN || rsp_len > self.buf_size as usize || rsp_len > response.len() {
            return None;
        }
        // SAFETY: `rsp_len <= self.buf_size` and `rsp_len <= response.len()`.
        unsafe {
            core::ptr::copy_nonoverlapping(
                self.rsp_addr as *const u8,
                response.as_mut_ptr(),
                rsp_len,
            );
        }
        Some(rsp_len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::psp::{Mailbox, Storage, Variant, mailbox::model::Model};
    use fstart_core::services::ManualTimer;

    const READY: u32 = 0x8000_0000;

    #[test]
    fn register_offsets_match_psp_crb_layout() {
        assert_eq!(MMIO_OFFSET, 0x1_04D0);
        assert_eq!(core::mem::offset_of!(Regs, ctrl_sts), 0x44);
        assert_eq!(core::mem::offset_of!(Regs, ctrl_start), 0x4C);
        assert_eq!(core::mem::offset_of!(Regs, cmd_size), 0x58);
        assert_eq!(core::mem::offset_of!(Regs, cmd_laddr), 0x5C);
        assert_eq!(core::mem::offset_of!(Regs, cmd_haddr), 0x60);
        assert_eq!(core::mem::offset_of!(Regs, rsp_size), 0x64);
        assert_eq!(core::mem::offset_of!(Regs, rsp_laddr), 0x68);
        assert_eq!(core::mem::offset_of!(Regs, rsp_haddr), 0x6C);
    }

    #[test]
    fn init_returns_none_when_psp_reports_ftpm_unsupported() {
        let model = Model::new(READY, |id, _| {
            assert_eq!(id, 0x05);
            0
        });
        let storage = std::boxed::Box::leak(std::boxed::Box::new(Storage::new()));
        let mut psp =
            Session::new(Mailbox::new(&model, Variant::Gn).with_timeout(100), storage).unwrap();
        let buf = std::boxed::Box::leak(std::vec![0u8; 2 * BUFFER_SIZE].into_boxed_slice());
        // SAFETY: unsupported capability bit returns before touching MMIO.
        let res = unsafe { Ftpm::init(0, &mut psp, &ManualTimer::new(), buf) };
        assert!(matches!(res, Ok(None)));
    }
}
