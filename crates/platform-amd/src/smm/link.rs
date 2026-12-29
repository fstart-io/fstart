// SPDX-License-Identifier: MIT OR Apache-2.0

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PspLink {
    bar: u32,
    report: u32,
}

impl PspLink {
    /// BSP only, before handler installation. SMM page tables map only the low
    /// 4 GiB, so a BAR or report above 4 GiB would fault after lock.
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
        #[inline(always)]
        pub(crate) fn mailbox(&self, variant: Variant) -> Mailbox<MmioTransport> {
            // SAFETY: the BAR the boot flow programmed and left mapped.
            Mailbox::new(unsafe { MmioTransport::new(self.bar.into()) }, variant)
        }

        /// Returns `None` after the first call (the OS can also raise the SW SMI).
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
