// SPDX-License-Identifier: MIT OR Apache-2.0
//! The PSP registration a handler does for normal mode: the installer says
//! where the PSP's mailbox is and where to report, and waits for the report
//! before anything that needs the PSP to know SMM ([`super::status`]).

/// What the handler needs for the PSP's SMM info: the SoC's part of
/// [`super::SmmConfig`], or one of its fields.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PspLink {
    /// The BAR of the PSP with the mailbox.
    bar: u32,
    /// Where the handler reports SmmInfo: a word of the firmware's reserved
    /// DRAM, which only the handler writes after the installation.
    report: u32,
}

impl PspLink {
    /// For the mailbox behind `bar`, with nothing reported. BSP only, before
    /// the handler is installed. The handler's page tables map the low
    /// 4 GiB: a BAR or a report above would fault in SMM, after the lock.
    pub fn new(bar: u64) -> Result<Self, &'static str> {
        static mut REPORT: u32 = super::status::NOT_SENT;
        let report = &raw mut REPORT;
        let link = Self {
            bar: u32::try_from(bar)
                .ok()
                .filter(|&bar| bar != 0)
                .ok_or("PSP BAR for SMM")?,
            report: u32::try_from(report as usize).map_err(|_| "SmmInfo report for SMM")?,
        };
        // SAFETY: firmware data; no handler that writes it runs yet.
        unsafe { fstart_core::mmio::write32(report, super::status::NOT_SENT) };
        Ok(link)
    }

    /// Have the installed handler register with the PSP: `trigger` raises
    /// [`super::sw::PSP_SMM_INFO`]. An error unless the PSP took it.
    pub fn register(
        &self,
        soc: &str,
        timer: &impl fstart_core::services::Timer,
        trigger: impl FnOnce(),
    ) -> Result<(), &'static str> {
        trigger();
        // SAFETY: the word of `new`.
        let read = || unsafe { fstart_core::mmio::read32(self.report as usize as *const u32) };
        super::status::smm_info(soc, super::status::wait(timer, read))
    }
}

#[cfg(feature = "smm")]
mod handler {
    use super::PspLink;
    use fstart_core::services::Timer;
    use fstart_driver_amd::psp::Variant;
    use fstart_driver_amd::psp::command::SmmInfo;
    use fstart_driver_amd::psp::mailbox::{Mailbox, MmioTransport, PspError};

    impl PspLink {
        /// The PSP's mailbox, spoken to as `variant`.
        #[inline(always)]
        pub(crate) fn mailbox(&self, variant: Variant) -> Mailbox<MmioTransport> {
            // SAFETY: the BAR the boot flow programmed and left mapped.
            Mailbox::new(unsafe { MmioTransport::new(self.bar.into()) }, variant)
        }

        /// Register this handler's buffers through `mailbox` and report the
        /// outcome ([`crate::smm::psp::register`]): `None` after the first
        /// time, as the OS can raise the SW SMI too.
        #[inline(always)]
        pub(crate) fn answer_registration(
            &self,
            mailbox: &Mailbox<MmioTransport>,
            timer: &impl Timer,
            info: impl FnOnce(SmmInfo) -> SmmInfo,
        ) -> Option<Result<(), PspError>> {
            let registration = crate::smm::psp::register(mailbox, timer, info)?;
            // SAFETY: the word the installer reserved for it.
            unsafe {
                fstart_core::mmio::write32(
                    self.report as usize as *mut u32,
                    crate::smm::status::of(registration),
                );
            }
            Some(registration)
        }
    }
}
