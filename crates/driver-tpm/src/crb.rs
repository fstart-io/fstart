// SPDX-License-Identifier: MIT OR Apache-2.0
//! The TPM 2.0 Command Response Buffer (CRB) interface (TCG PC Client PTP
//! 1.07 §6.5.3), memory mapped one 4 KiB page per locality at `FED4_0000h`
//! for discrete PC Client CRB TPM 2.0 devices (ACPI `TPM2` Start Method 7).
//!
//! Note: AMD PSP fTPM uses DRAM-resident command/response buffers with ACPI
//! Start Method 2 rather than the `FED4_0000h` register CRB window.

use crate::POLL_US;
use embedded_hal::delay::DelayNs;
use fstart_core::mmio::{MmioReadOnly, MmioReadWrite, read8, write8};
use fstart_core::services::poll_tries;
use tock_registers::interfaces::{Readable, Writeable};
use tock_registers::{register_bitfields, register_structs};
use zerocopy::FromBytes;

use crate::{
    Error, Family, HEADER_SIZE, TpmResponseHeader, Transport,
    tis::{self, DidVid, Identity, InterfaceId, LOCALITY_SIZE},
};

/// Locality 0 on PC platforms (PTP §6.3.2).
pub const BASE: usize = tis::BASE;
/// Control area offset within a locality (`TPM_CRB_CTRL_REQ_x`, ACPI `TPM2`
/// Control Area Address for Start Method 7).
pub const CONTROL_AREA_OFFSET: usize = 0x40;
/// Start of the locality's CRB data buffer (`TPM_CRB_DATA_BUFFER_x`, PTP §6.5.3.4).
pub const DATA_BUFFER_OFFSET: usize = 0x80;

register_bitfields![u32,
    /// `TPM_LOC_STATE_x`, locality offset `0x000` (32 bits).
    pub LocState [
        TPM_ESTABLISHED OFFSET(0) NUMBITS(1) [],
        LOC_ASSIGNED OFFSET(1) NUMBITS(1) [],
        ACTIVE_LOCALITY OFFSET(2) NUMBITS(3) [],
        TPM_REG_VALID_STS OFFSET(7) NUMBITS(1) []
    ],
    /// `TPM_LOC_CTRL_x`, locality offset `0x008` (32 bits).
    pub LocCtrl [
        REQUEST_ACCESS OFFSET(0) NUMBITS(1) [],
        RELINQUISH OFFSET(1) NUMBITS(1) [],
        SEIZE OFFSET(2) NUMBITS(1) [],
        RESET_ESTABLISHMENT OFFSET(3) NUMBITS(1) []
    ],
    /// `TPM_LOC_STS_x`, locality offset `0x00C` (32 bits).
    pub LocSts [
        GRANTED OFFSET(0) NUMBITS(1) [],
        BEEN_SEIZED OFFSET(1) NUMBITS(1) []
    ],
    /// `TPM_CRB_CTRL_REQ_x`, locality offset `0x040` (32 bits).
    pub CtrlReq [
        CMD_READY OFFSET(0) NUMBITS(1) [],
        GO_IDLE OFFSET(1) NUMBITS(1) []
    ],
    /// `TPM_CRB_CTRL_STS_x`, locality offset `0x044` (32 bits).
    pub CtrlSts [
        TPM_STS OFFSET(0) NUMBITS(1) [],
        TPM_IDLE OFFSET(1) NUMBITS(1) []
    ],
    /// `TPM_CRB_CTRL_CANCEL_x`, locality offset `0x048` (32 bits).
    pub CtrlCancel [
        CANCEL OFFSET(0) NUMBITS(1) []
    ],
    /// `TPM_CRB_CTRL_START_x`, locality offset `0x04C` (32 bits).
    pub CtrlStart [
        START OFFSET(0) NUMBITS(1) []
    ]
];

register_structs! {
    /// The CRB control area (PTP 1.07 Table 23 from `TPM_CRB_CTRL_REQ_x`
    /// on), which the ACPI `TPM2` table's control area address names. A
    /// discrete TPM has one in each locality page ([`Locality`]) and says
    /// there where its buffers are. A firmware TPM that ACPI starts has
    /// the control area alone, and the platform firmware writes the buffers
    /// it gives the TPM into it.
    pub ControlArea {
        (0x00 => pub req: MmioReadWrite<u32, CtrlReq::Register>),
        (0x04 => pub sts: MmioReadOnly<u32, CtrlSts::Register>),
        (0x08 => pub cancel: MmioReadWrite<u32, CtrlCancel::Register>),
        (0x0C => pub start: MmioReadWrite<u32, CtrlStart::Register>),
        (0x10 => pub int_enable: MmioReadWrite<u32>),
        (0x14 => pub int_status: MmioReadWrite<u32>),
        (0x18 => pub cmd_size: MmioReadWrite<u32>),
        (0x1C => pub cmd_laddr: MmioReadWrite<u32>),
        (0x20 => pub cmd_haddr: MmioReadWrite<u32>),
        (0x24 => pub rsp_size: MmioReadWrite<u32>),
        (0x28 => pub rsp_laddr: MmioReadWrite<u32>),
        (0x2C => pub rsp_haddr: MmioReadWrite<u32>),
        (0x30 => @END),
    }
}

register_structs! {
    /// One CRB locality register page (PTP 1.07 Table 23).
    pub Locality {
        (0x000 => pub loc_state: MmioReadOnly<u32, LocState::Register>),
        (0x004 => _reserved0),
        (0x008 => pub loc_ctrl: MmioReadWrite<u32, LocCtrl::Register>),
        (0x00C => pub loc_sts: MmioReadOnly<u32, LocSts::Register>),
        (0x010 => _reserved1),
        (0x030 => pub interface_id: MmioReadOnly<u32, InterfaceId::Register>),
        (0x034 => pub did_vid: MmioReadOnly<u32, DidVid::Register>),
        (0x038 => _reserved2),
        (0x040 => pub control: ControlArea),
        (0x070 => _reserved3),
        (0x1000 => @END),
    }
}

/// PTP 1.07 Table 16 timeouts (microseconds).
const TIMEOUT_A: u32 = 750_000;
const TIMEOUT_B: u32 = 2_000_000;
const TIMEOUT_C: u32 = 200_000;
const TIMEOUT_COMMAND: u32 = 120_000_000;

/// A TPM 2.0 CRB transport at a locality.
pub struct Crb<D> {
    base: usize,
    locality: u8,
    delay: D,
}

impl<D: DelayNs> Crb<D> {
    /// Create a CRB transport with locality 0 at `base`.
    ///
    /// # Safety
    /// `base..base + tis::SIZE` decodes to the CRB TPM (or nothing) and no
    /// other code drives it while this value exists.
    pub const unsafe fn new(base: usize, delay: D) -> Self {
        Self {
            base,
            locality: 0,
            delay,
        }
    }

    /// Select the locality used by subsequent commands; claimed on use.
    pub fn set_locality(&mut self, locality: u8) {
        self.locality = locality.min(4);
    }

    fn locality_base(&self, locality: u8) -> usize {
        self.base + usize::from(locality) * LOCALITY_SIZE
    }

    fn regs(&self, locality: u8) -> &Locality {
        // SAFETY: `new` guarantees the window; the page is in range.
        unsafe { &*(self.locality_base(locality) as *const Locality) }
    }

    fn wait(&mut self, timeout_us: u32, mut done: impl FnMut(&Locality) -> bool) -> bool {
        let addr = self.locality_base(self.locality);
        poll_tries(
            &mut self.delay,
            timeout_us.div_ceil(POLL_US),
            POLL_US,
            || {
                // SAFETY: `new` guarantees the window; the page is in range.
                done(unsafe { &*(addr as *const Locality) }).then_some(())
            },
        )
        .is_some()
    }

    /// Identify a CRB TPM at locality 0, or `None` if absent or non-CRB.
    pub fn probe(&self) -> Option<Identity> {
        let regs = self.regs(0);
        let loc = regs.loc_state.extract();
        if loc.get() == u32::MAX || !loc.is_set(LocState::TPM_REG_VALID_STS) {
            return None;
        }
        let id = regs.interface_id.extract();
        if id.get() == u32::MAX || !id.matches_all(InterfaceId::INTERFACE_TYPE::Crb) {
            return None;
        }
        let did_vid = regs.did_vid.extract();
        if matches!(did_vid.get(), 0 | u32::MAX) {
            return None;
        }
        Some(Identity {
            family: Family::Tpm20,
            vendor: did_vid.read(DidVid::VID) as u16,
            device: did_vid.read(DidVid::DID) as u16,
            revision: id.read(InterfaceId::RID) as u8,
        })
    }

    fn locality_active(regs: &Locality, locality: u8) -> bool {
        let st = regs.loc_state.extract();
        st.is_set(LocState::TPM_REG_VALID_STS)
            && st.is_set(LocState::LOC_ASSIGNED)
            && st.read(LocState::ACTIVE_LOCALITY) == u32::from(locality)
    }

    /// Claim the current locality.
    pub fn request_locality(&mut self) -> Result<(), Error> {
        let loc = self.locality;
        if Self::locality_active(self.regs(loc), loc) {
            return Ok(());
        }
        self.regs(loc).loc_ctrl.write(LocCtrl::REQUEST_ACCESS::SET);
        if self.wait(TIMEOUT_A, |r| Self::locality_active(r, loc)) {
            Ok(())
        } else {
            Err(Error::Locality)
        }
    }

    /// Transition the CRB interface from Idle to Ready (PTP §6.5.3.6).
    fn cmd_ready(&mut self) -> Result<(), Error> {
        let regs = self.regs(self.locality);
        if regs.control.sts.is_set(CtrlSts::TPM_STS) {
            return Err(Error::Protocol);
        }
        regs.control.req.write(CtrlReq::CMD_READY::SET);
        if !self.wait(TIMEOUT_C, |r| {
            !r.control.req.is_set(CtrlReq::CMD_READY) && !r.control.sts.is_set(CtrlSts::TPM_IDLE)
        }) {
            return Err(Error::Timeout);
        }
        Ok(())
    }

    /// Transition the CRB interface back to Idle (PTP §6.5.3.6) so conforming
    /// TPMs without `CapCRBIdleBypass` accept the next `cmdReady` transition.
    fn go_idle(&mut self) -> Result<(), Error> {
        self.regs(self.locality)
            .control
            .req
            .write(CtrlReq::GO_IDLE::SET);
        if !self.wait(TIMEOUT_C, |r| !r.control.req.is_set(CtrlReq::GO_IDLE)) {
            return Err(Error::Timeout);
        }
        Ok(())
    }

    /// Validate that a hardware-reported buffer lies completely inside this
    /// locality's mapped CRB data aperture (`loc_base + 0x80 .. loc_base + 0x1000`).
    fn validate_buffer(
        &self,
        addr_lo: u32,
        addr_hi: u32,
        size: u32,
    ) -> Result<(usize, usize), Error> {
        let size = size as usize;
        if size < HEADER_SIZE {
            return Err(Error::Protocol);
        }
        let raw_addr = (u64::from(addr_hi) << 32) | u64::from(addr_lo);
        let addr = usize::try_from(raw_addr).map_err(|_| Error::Protocol)?;
        let end = addr.checked_add(size).ok_or(Error::Protocol)?;
        let loc_base = self.locality_base(self.locality);
        let win_start = loc_base
            .checked_add(DATA_BUFFER_OFFSET)
            .ok_or(Error::Protocol)?;
        let win_end = loc_base.checked_add(LOCALITY_SIZE).ok_or(Error::Protocol)?;
        if addr < win_start || end > win_end {
            return Err(Error::Protocol);
        }
        Ok((addr, size))
    }

    fn cmd_buffer(&self) -> Result<(usize, usize), Error> {
        let regs = self.regs(self.locality);
        self.validate_buffer(
            regs.control.cmd_laddr.get(),
            regs.control.cmd_haddr.get(),
            regs.control.cmd_size.get(),
        )
    }

    fn rsp_buffer(&self) -> Result<(usize, usize), Error> {
        let regs = self.regs(self.locality);
        self.validate_buffer(
            regs.control.rsp_laddr.get(),
            regs.control.rsp_haddr.get(),
            regs.control.rsp_size.get(),
        )
    }

    fn execute(&mut self, command: &[u8], response: &mut [u8]) -> Result<usize, Error> {
        let (cmd_addr, cmd_size) = self.cmd_buffer()?;
        if command.len() > cmd_size {
            return Err(Error::Response);
        }
        for (i, &byte) in command.iter().enumerate() {
            // SAFETY: `validate_buffer` proved `cmd_addr..cmd_addr + cmd_size`
            // lies within this locality's mapped CRB data aperture.
            unsafe { write8((cmd_addr + i) as *mut u8, byte) };
        }

        // PTP §6.5.3.2: clear any stale cancel before asserting START.
        let regs = self.regs(self.locality);
        regs.control.cancel.write(CtrlCancel::CANCEL::CLEAR);
        regs.control.start.write(CtrlStart::START::SET);
        if !self.wait(TIMEOUT_COMMAND, |r| {
            !r.control.start.is_set(CtrlStart::START)
        }) {
            self.regs(self.locality)
                .control
                .cancel
                .write(CtrlCancel::CANCEL::SET);
            let cleared = self.wait(TIMEOUT_B, |r| !r.control.start.is_set(CtrlStart::START));
            self.regs(self.locality)
                .control
                .cancel
                .write(CtrlCancel::CANCEL::CLEAR);
            return Err(if cleared {
                Error::Timeout
            } else {
                Error::Protocol
            });
        }
        if self
            .regs(self.locality)
            .control
            .sts
            .is_set(CtrlSts::TPM_STS)
        {
            return Err(Error::Protocol);
        }

        let (rsp_addr, rsp_size) = self.rsp_buffer()?;
        for (i, slot) in response[..HEADER_SIZE].iter_mut().enumerate() {
            // SAFETY: `validate_buffer` proved `rsp_addr..rsp_addr + rsp_size`
            // lies within this locality's mapped CRB data aperture.
            *slot = unsafe { read8((rsp_addr + i) as *const u8) };
        }
        let header = TpmResponseHeader::read_from_bytes(&response[..HEADER_SIZE])
            .map_err(|_| Error::Response)?;
        let total = header.size.get() as usize;
        if total < HEADER_SIZE || total > rsp_size || total > response.len() {
            return Err(Error::Response);
        }
        for (i, slot) in response[HEADER_SIZE..total].iter_mut().enumerate() {
            // SAFETY: `HEADER_SIZE + i < total <= rsp_size`.
            *slot = unsafe { read8((rsp_addr + HEADER_SIZE + i) as *const u8) };
        }
        Ok(total)
    }
}

impl<D: DelayNs> Transport for Crb<D> {
    fn transmit(&mut self, command: &[u8], response: &mut [u8]) -> Result<usize, Error> {
        if command.len() < HEADER_SIZE || response.len() < HEADER_SIZE {
            return Err(Error::Response);
        }
        self.request_locality()?;
        self.cmd_ready()?;
        let result = self.execute(command, response);
        // Always return to Idle after a transaction (PTP §6.5.3.6) so
        // back-to-back commands work on TPMs without CapCRBIdleBypass.
        let idle = self.go_idle();
        match (result, idle) {
            (Ok(n), Ok(())) => Ok(n),
            (Err(e), _) => Err(e),
            (Ok(_), Err(e)) => Err(e),
        }
    }

    fn wait_ms(&mut self, ms: u32) {
        self.delay.delay_ms(ms);
    }

    fn release(&mut self) {
        let _ = self.go_idle();
        self.regs(self.locality)
            .loc_ctrl
            .write(LocCtrl::RELINQUISH::SET);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockDelay;
    impl DelayNs for MockDelay {
        fn delay_ns(&mut self, _: u32) {}
    }

    /// Aligned 4 KiB backing page for a mock CRB locality 0.
    #[repr(align(4096))]
    struct MockPage([u8; 0x1000]);

    impl MockPage {
        fn init(&mut self) {
            let base = self.0.as_ptr() as usize;
            let data = (base + DATA_BUFFER_OFFSET) as u64;
            let write_u32 = |buf: &mut [u8], off: usize, val: u32| {
                buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
            };
            // LocState: valid + assigned + activeLocality=0
            write_u32(&mut self.0, 0x000, (1 << 7) | (1 << 1));
            // InterfaceId: CRB (1), RID = 0x02
            write_u32(&mut self.0, 0x030, 1 | (0x02 << 24));
            // DID/VID: discrete CRB TPM example
            write_u32(&mut self.0, 0x034, (0x0001 << 16) | 0x15D1);
            // Start in Idle (TPM_IDLE = 1)
            write_u32(&mut self.0, 0x044, 1 << 1);
            // Cmd/Rsp buffer at offset 0x80, size 0xF80
            write_u32(&mut self.0, 0x058, 0xF80);
            write_u32(&mut self.0, 0x05C, data as u32);
            write_u32(&mut self.0, 0x060, (data >> 32) as u32);
            write_u32(&mut self.0, 0x064, 0xF80);
            write_u32(&mut self.0, 0x068, data as u32);
            write_u32(&mut self.0, 0x06C, (data >> 32) as u32);
        }
    }

    /// Stateful PTP CRB simulator without Idle Bypass (`CapCRBIdleBypass=0`):
    /// ignores `CMD_READY` unless currently in Idle, requires `GO_IDLE` between
    /// commands, and supports simulating a single command timeout + cancel.
    struct StatefulCrb {
        base: usize,
        in_idle: bool,
        timeout_next: bool,
        cancel_seen: bool,
    }

    impl DelayNs for StatefulCrb {
        fn delay_ns(&mut self, _: u32) {
            unsafe {
                let req = (self.base + 0x040) as *mut u32;
                let sts = (self.base + 0x044) as *mut u32;
                let cancel = (self.base + 0x048) as *mut u32;
                let start = (self.base + 0x04C) as *mut u32;
                let req_val = fstart_core::mmio::read32(req);
                if req_val & 1 != 0 {
                    // CMD_READY: only honoured from Idle when CapCRBIdleBypass=0.
                    if self.in_idle {
                        self.in_idle = false;
                        fstart_core::mmio::write32(sts, 0);
                        fstart_core::mmio::write32(req, 0);
                    }
                } else if req_val & 2 != 0 {
                    // GO_IDLE
                    self.in_idle = true;
                    fstart_core::mmio::write32(sts, 1 << 1);
                    fstart_core::mmio::write32(req, 0);
                }
                if fstart_core::mmio::read32(start) & 1 != 0 {
                    if self.timeout_next {
                        if fstart_core::mmio::read32(cancel) & 1 != 0 {
                            self.cancel_seen = true;
                            self.timeout_next = false;
                            fstart_core::mmio::write32(start, 0);
                        }
                    } else {
                        fstart_core::mmio::write32(start, 0);
                    }
                }
            }
        }
    }

    #[test]
    fn probe_identifies_crb_and_rejects_fifo_or_invalid_loc_state() {
        let mut page = MockPage([0; 0x1000]);
        page.init();
        let base = page.0.as_mut_ptr() as usize;
        let crb = unsafe { Crb::new(base, MockDelay) };
        assert_eq!(
            crb.probe(),
            Some(Identity {
                family: Family::Tpm20,
                vendor: 0x15D1,
                device: 0x0001,
                revision: 2,
            })
        );
        // Clear TPM_REG_VALID_STS -> probe returns None.
        unsafe { fstart_core::mmio::write32(base as *mut u32, 0) };
        assert_eq!(crb.probe(), None);
        // Restore valid loc_state, switch InterfaceType to FIFO (0) -> None.
        unsafe {
            fstart_core::mmio::write32(base as *mut u32, (1 << 7) | (1 << 1));
            fstart_core::mmio::write32((base + 0x030) as *mut u32, 0);
        }
        assert_eq!(crb.probe(), None);
    }

    #[test]
    fn back_to_back_commands_and_timeout_cancel_recovery_work_without_idle_bypass() {
        let mut page = MockPage([0; 0x1000]);
        page.init();
        let base = page.0.as_mut_ptr() as usize;
        let rsp_addr = (base + 0x200) as u64;
        let expected_rsp = [
            0x80, 0x01, 0x00, 0x00, 0x00, 0x0c, 0x00, 0x00, 0x00, 0x00, 0xde, 0xad,
        ];
        // Through `base`, like the driver: writing `page.0` directly would
        // invalidate the pointer the driver holds.
        unsafe {
            fstart_core::mmio::write32((base + 0x064) as *mut u32, 0x200);
            fstart_core::mmio::write32((base + 0x068) as *mut u32, rsp_addr as u32);
            fstart_core::mmio::write32((base + 0x06C) as *mut u32, (rsp_addr >> 32) as u32);
            core::ptr::copy_nonoverlapping(
                expected_rsp.as_ptr(),
                (base + 0x200) as *mut u8,
                expected_rsp.len(),
            );
        }

        let mut crb = unsafe {
            Crb::new(
                base,
                StatefulCrb {
                    base,
                    in_idle: true,
                    timeout_next: false,
                    cancel_seen: false,
                },
            )
        };
        let cmd = [
            0x80, 0x01, 0x00, 0x00, 0x00, 0x0c, 0x00, 0x00, 0x01, 0x44, 0x00, 0x00,
        ];
        let mut rsp = [0u8; 32];

        // Two consecutive commands on a no-Idle-Bypass TPM must both succeed.
        assert_eq!(crb.transmit(&cmd, &mut rsp), Ok(12));
        assert_eq!(&rsp[..12], &expected_rsp);
        assert_eq!(crb.transmit(&cmd, &mut rsp), Ok(12));

        // The timeout takes TIMEOUT_COMMAND of 10 us polls: 12 million
        // mock register accesses, hours under Miri.
        if cfg!(miri) {
            return;
        }
        // Simulate a timeout: CANCEL is asserted, START clears, CANCEL is cleared,
        // and the following command still succeeds.
        crb.delay.timeout_next = true;
        assert_eq!(crb.transmit(&cmd, &mut rsp), Err(Error::Timeout));
        assert!(crb.delay.cancel_seen);
        assert_eq!(
            unsafe { fstart_core::mmio::read32((base + 0x048) as *const u32) },
            0
        );
        assert_eq!(crb.transmit(&cmd, &mut rsp), Ok(12));
    }

    #[test]
    fn rejects_buffer_addresses_outside_locality_data_aperture() {
        let mut page = MockPage([0; 0x1000]);
        page.init();
        let base = page.0.as_mut_ptr() as usize;
        // Point cmd_addr outside the locality page.
        let bad_addr = (base + LOCALITY_SIZE) as u64;
        unsafe {
            fstart_core::mmio::write32((base + 0x05C) as *mut u32, bad_addr as u32);
            fstart_core::mmio::write32((base + 0x060) as *mut u32, (bad_addr >> 32) as u32);
        }
        let mut crb = unsafe {
            Crb::new(
                base,
                StatefulCrb {
                    base,
                    in_idle: true,
                    timeout_next: false,
                    cancel_seen: false,
                },
            )
        };
        let cmd = [0x80, 0x01, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x01, 0x44];
        let mut rsp = [0u8; 32];
        assert_eq!(crb.transmit(&cmd, &mut rsp), Err(Error::Protocol));
        // Even on error after cmd_ready, the TPM was returned to Idle.
        assert!(crb.delay.in_idle);
    }
}
