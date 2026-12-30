// SPDX-License-Identifier: MIT OR Apache-2.0
//! The TPM 2.0 Command Response Buffer (CRB) interface (TCG PC Client PTP
//! 1.07 §6.5.3), memory mapped one 4 KiB page per locality at `FED4_0000h`
//! for discrete PC Client CRB TPM 2.0 devices (ACPI `TPM2` Start Method 7).
//!
//! Note: AMD PSP fTPM uses DRAM-resident command/response buffers with ACPI
//! Start Method 2 rather than the `FED4_0000h` register CRB window.

use crate::POLL_US;
use embedded_hal::delay::DelayNs;
use fstart_core::mmio::{MmioBus, read8, write8};
use fstart_core::services::poll_tries;
use tock_registers::{Read, Write, register_bitfields, register_map};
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

register_map! {
    #![bus(MmioBus)]
    /// The CRB control area (PTP 1.07 Table 23 from `TPM_CRB_CTRL_REQ_x`
    /// on), which the ACPI `TPM2` table's control area address names. A
    /// discrete TPM has one in each locality page ([`locality`]) and says
    /// there where its buffers are. A firmware TPM that ACPI starts has
    /// the control area alone, and the platform firmware writes the buffers
    /// it gives the TPM into it.
    pub control_area {
        0x00 => req: CtrlReq::Register { Read, Write },
        0x04 => sts: CtrlSts::Register { Read },
        0x08 => cancel: CtrlCancel::Register { Read, Write },
        0x0C => start: CtrlStart::Register { Read, Write },
        0x10 => int_enable: u32 { Read, Write },
        0x14 => int_status: u32 { Read, Write },
        0x18 => cmd_size: u32 { Read, Write },
        0x1C => cmd_laddr: u32 { Read, Write },
        0x20 => cmd_haddr: u32 { Read, Write },
        0x24 => rsp_size: u32 { Read, Write },
        0x28 => rsp_laddr: u32 { Read, Write },
        0x2C => rsp_haddr: u32 { Read, Write },
    },
    /// One CRB locality register page (PTP 1.07 Table 23).
    pub locality {
        0x000 => loc_state: LocState::Register { Read },
        0x004 => _,
        0x008 => loc_ctrl: LocCtrl::Register { Read, Write },
        0x00C => loc_sts: LocSts::Register { Read },
        0x010 => _,
        0x030 => interface_id: InterfaceId::Register { Read },
        0x034 => did_vid: DidVid::Register { Read },
        0x038 => _,
        0x040 => control: control_area,
        0x070 => _: 0xf90,
    },
}

use control_area::Interface as _;
use locality::Interface as _;

/// PTP 1.07 Table 16 timeouts (microseconds).
const TIMEOUT_A: u32 = 750_000;
const TIMEOUT_B: u32 = 2_000_000;
const TIMEOUT_C: u32 = 200_000;
const TIMEOUT_COMMAND: u32 = 120_000_000;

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

    fn regs(&self, locality: u8) -> locality::Real {
        // SAFETY: `new` guarantees the window; the page is in range.
        unsafe { locality::Real::new(MmioBus::from_addr(self.locality_base(locality))) }
    }

    fn wait(&mut self, timeout_us: u32, mut done: impl FnMut(locality::Real) -> bool) -> bool {
        let addr = self.locality_base(self.locality);
        poll_tries(
            &mut self.delay,
            timeout_us.div_ceil(POLL_US),
            POLL_US,
            || {
                // SAFETY: `new` guarantees the window; the page is in range.
                done(unsafe { locality::Real::new(MmioBus::from_addr(addr)) }).then_some(())
            },
        )
        .is_some()
    }

    pub fn probe(&self) -> Option<Identity> {
        let regs = self.regs(0);
        let loc = regs.loc_state().extract();
        if loc.get() == u32::MAX || !loc.is_set(LocState::TPM_REG_VALID_STS) {
            return None;
        }
        let id = regs.interface_id().extract();
        if id.get() == u32::MAX || !id.matches_all(InterfaceId::INTERFACE_TYPE::Crb) {
            return None;
        }
        let did_vid = regs.did_vid().extract();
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

    fn locality_active(regs: locality::Real, locality: u8) -> bool {
        let st = regs.loc_state().extract();
        st.is_set(LocState::TPM_REG_VALID_STS)
            && st.is_set(LocState::LOC_ASSIGNED)
            && st.read(LocState::ACTIVE_LOCALITY) == u32::from(locality)
    }

    pub fn request_locality(&mut self) -> Result<(), Error> {
        let loc = self.locality;
        if Self::locality_active(self.regs(loc), loc) {
            return Ok(());
        }
        self.regs(loc)
            .loc_ctrl()
            .write(LocCtrl::REQUEST_ACCESS::SET);
        if self.wait(TIMEOUT_A, |r| Self::locality_active(r, loc)) {
            Ok(())
        } else {
            Err(Error::Locality)
        }
    }

    /// Transition the CRB interface from Idle to Ready (PTP §6.5.3.6).
    fn cmd_ready(&mut self) -> Result<(), Error> {
        let regs = self.regs(self.locality);
        if regs.control().sts().is_set(CtrlSts::TPM_STS) {
            return Err(Error::Protocol);
        }
        regs.control().req().write(CtrlReq::CMD_READY::SET);
        if !self.wait(TIMEOUT_C, |r| {
            !r.control().req().is_set(CtrlReq::CMD_READY)
                && !r.control().sts().is_set(CtrlSts::TPM_IDLE)
        }) {
            return Err(Error::Timeout);
        }
        Ok(())
    }

    /// Transition the CRB interface back to Idle (PTP §6.5.3.6) so conforming
    /// TPMs without `CapCRBIdleBypass` accept the next `cmdReady` transition.
    fn go_idle(&mut self) -> Result<(), Error> {
        self.regs(self.locality)
            .control()
            .req()
            .write(CtrlReq::GO_IDLE::SET);
        if !self.wait(TIMEOUT_C, |r| !r.control().req().is_set(CtrlReq::GO_IDLE)) {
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
            regs.control().cmd_laddr().get(),
            regs.control().cmd_haddr().get(),
            regs.control().cmd_size().get(),
        )
    }

    fn rsp_buffer(&self) -> Result<(usize, usize), Error> {
        let regs = self.regs(self.locality);
        self.validate_buffer(
            regs.control().rsp_laddr().get(),
            regs.control().rsp_haddr().get(),
            regs.control().rsp_size().get(),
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
        regs.control().cancel().write(CtrlCancel::CANCEL::CLEAR);
        regs.control().start().write(CtrlStart::START::SET);
        if !self.wait(TIMEOUT_COMMAND, |r| {
            !r.control().start().is_set(CtrlStart::START)
        }) {
            self.regs(self.locality)
                .control()
                .cancel()
                .write(CtrlCancel::CANCEL::SET);
            let cleared = self.wait(TIMEOUT_B, |r| !r.control().start().is_set(CtrlStart::START));
            self.regs(self.locality)
                .control()
                .cancel()
                .write(CtrlCancel::CANCEL::CLEAR);
            return Err(if cleared {
                Error::Timeout
            } else {
                Error::Protocol
            });
        }
        if self
            .regs(self.locality)
            .control()
            .sts()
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
            .loc_ctrl()
            .write(LocCtrl::RELINQUISH::SET);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fstart_core::mmio::MmioRegister;
    use tock_registers::interfaces::Writeable as _;

    struct MockDelay;
    impl DelayNs for MockDelay {
        fn delay_ns(&mut self, _: u32) {}
    }

    /// Simulate hardware updating a read-only register inside a `MockPage`
    /// without casting a read-only register reference to a writable one.
    unsafe fn mock_reg<R: tock_registers::RegisterLongName>(
        base: usize,
        offset: usize,
    ) -> MmioRegister<u32, R> {
        // SAFETY: caller provides a 4 KiB-aligned `MockPage` base address and
        // an aligned register offset within it.
        unsafe { MmioRegister::new(base + offset) }
    }

    unsafe fn locality(base: usize) -> locality::Real {
        // SAFETY: caller provides a 4 KiB-aligned `MockPage` base address.
        unsafe { locality::Real::new(MmioBus::from_addr(base)) }
    }
    #[repr(align(4096))]
    struct MockPage([u8; 0x1000]);

    impl MockPage {
        fn init(&mut self) {
            let base = self.0.as_mut_ptr() as usize;
            let data = (base + DATA_BUFFER_OFFSET) as u64;
            let regs = unsafe { locality(base) };
            unsafe {
                mock_reg::<LocState::Register>(base, <MmioBus as locality::Bus>::loc_state_offset)
                    .write(LocState::TPM_REG_VALID_STS::SET + LocState::LOC_ASSIGNED::SET);
                mock_reg::<InterfaceId::Register>(
                    base,
                    <MmioBus as locality::Bus>::interface_id_offset,
                )
                .write(InterfaceId::INTERFACE_TYPE::Crb + InterfaceId::RID.val(0x02));
                mock_reg::<DidVid::Register>(base, <MmioBus as locality::Bus>::did_vid_offset)
                    .write(DidVid::DID.val(0x0001) + DidVid::VID.val(0x15D1));
                mock_reg::<CtrlSts::Register>(
                    base,
                    CONTROL_AREA_OFFSET + <MmioBus as control_area::Bus>::sts_offset,
                )
                .write(CtrlSts::TPM_IDLE::SET);
            }
            regs.control().cmd_size().set(0xF80);
            regs.control().cmd_laddr().set(data as u32);
            regs.control().cmd_haddr().set((data >> 32) as u32);
            regs.control().rsp_size().set(0xF80);
            regs.control().rsp_laddr().set(data as u32);
            regs.control().rsp_haddr().set((data >> 32) as u32);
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
            let regs = unsafe { locality(self.base) };
            let sts = unsafe {
                mock_reg::<CtrlSts::Register>(
                    self.base,
                    CONTROL_AREA_OFFSET + <MmioBus as control_area::Bus>::sts_offset,
                )
            };
            let req = regs.control().req().extract();
            if req.is_set(CtrlReq::CMD_READY) {
                if self.in_idle {
                    self.in_idle = false;
                    sts.set(0);
                    regs.control().req().set(0);
                }
            } else if req.is_set(CtrlReq::GO_IDLE) {
                // GO_IDLE
                self.in_idle = true;
                sts.write(CtrlSts::TPM_IDLE::SET);
                regs.control().req().set(0);
            }
            if regs.control().start().is_set(CtrlStart::START) {
                if self.timeout_next {
                    if regs.control().cancel().is_set(CtrlCancel::CANCEL) {
                        self.cancel_seen = true;
                        self.timeout_next = false;
                        regs.control().start().set(0);
                    }
                } else {
                    regs.control().start().set(0);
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
        unsafe {
            mock_reg::<LocState::Register>(base, <MmioBus as locality::Bus>::loc_state_offset)
                .set(0);
        }
        assert_eq!(crb.probe(), None);
        unsafe {
            mock_reg::<LocState::Register>(base, <MmioBus as locality::Bus>::loc_state_offset)
                .write(LocState::TPM_REG_VALID_STS::SET + LocState::LOC_ASSIGNED::SET);
            mock_reg::<InterfaceId::Register>(
                base,
                <MmioBus as locality::Bus>::interface_id_offset,
            )
            .write(InterfaceId::INTERFACE_TYPE::Fifo);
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
        let regs = unsafe { locality(base) };
        regs.control().rsp_size().set(0x200);
        regs.control().rsp_laddr().set(rsp_addr as u32);
        regs.control().rsp_haddr().set((rsp_addr >> 32) as u32);
        unsafe {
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

        assert_eq!(crb.transmit(&cmd, &mut rsp), Ok(12));
        assert_eq!(&rsp[..12], &expected_rsp);
        assert_eq!(crb.transmit(&cmd, &mut rsp), Ok(12));

        // The timeout takes TIMEOUT_COMMAND of 10 us polls: 12 million
        // mock register accesses, hours under Miri.
        if cfg!(miri) {
            return;
        }
        crb.delay.timeout_next = true;
        assert_eq!(crb.transmit(&cmd, &mut rsp), Err(Error::Timeout));
        assert!(crb.delay.cancel_seen);
        assert_eq!(regs.control().cancel().get(), 0);
        assert_eq!(crb.transmit(&cmd, &mut rsp), Ok(12));
    }

    #[test]
    fn rejects_buffer_addresses_outside_locality_data_aperture() {
        let mut page = MockPage([0; 0x1000]);
        page.init();
        let base = page.0.as_mut_ptr() as usize;
        let bad_addr = (base + LOCALITY_SIZE) as u64;
        let regs = unsafe { locality(base) };
        regs.control().cmd_laddr().set(bad_addr as u32);
        regs.control().cmd_haddr().set((bad_addr >> 32) as u32);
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
        assert!(crb.delay.in_idle);
    }
}
