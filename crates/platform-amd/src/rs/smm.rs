// SPDX-License-Identifier: MIT OR Apache-2.0
//! RS/Brh SMM handler (`AmdPspSmmV2Rs` / `AmdPlatformRasRsSmm`; local MCA SMI via PPR 55901 §2.1.18.1.3).

use fstart_driver_amd::fch::acpimmio::AcpiPorts;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub ports: AcpiPorts,
    /// IOS0's PSP BAR, below 4 GiB: the handler's page tables map the low
    /// 4 GiB only.
    pub psp_bar: u32,
    /// Offset of the C2P mailbox inside `psp_bar` (`0x1_0570` on RS,
    /// `0x1_0970` on Brh).
    pub psp_c2p_offset: u32,
    /// The low ECAM used by the RS RAS handler, or zero for the common
    /// MMIO-only PSP handler (e.g. an ECAM window outside the SMM map).
    pub ecam_base: u32,
    pub sleep_notify: Option<crate::smm::SleepNotify>,
    pub einj: bool,
    pub report: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    pub smm_info: u32,
    pub einj: u32,
    pub p2c_requests: u32,
    pub p2c_command: u32,
}

impl Report {
    pub const NONE: Self = Self {
        smm_info: crate::smm::status::NOT_SENT,
        einj: crate::smm::status::NOT_SENT,
        p2c_requests: 0,
        p2c_command: 0,
    };
}

#[cfg(feature = "bundle")]
pub struct Smi<'a, H> {
    pub fch: &'a H,
    pub config: Config,
}

#[cfg(feature = "bundle")]
impl<H: fstart_driver_amd::fch::FchHw> fstart_arch::x86::cpu::amd::smm::SmiControl for Smi<'_, H> {
    type HandlerConfig = Config;

    fn smm_handler_config(&self) -> Config {
        self.config
    }

    fn disable_smi(&self) {
        fstart_driver_amd::fch::smi::disable(self.fch.acpi());
    }

    fn enable_smi(&self) {
        fstart_driver_amd::fch::smi::enable_psp(self.fch.acpi());
    }
}

#[cfg(feature = "smm")]
pub use handler::{enter_cpu, handle, handle_with};

#[cfg(feature = "smm")]
mod handler {
    use super::{Config, Report};
    use crate::smm::ras::{self, Delivery, Event, Policy};
    use crate::smm::{SmmFch, psp as smm_psp, sw};
    use fstart_core::mmio::{read32, write32};
    use fstart_driver_amd::ccx::tsc::Tsc;
    use fstart_driver_amd::fch::FchHw;
    use fstart_driver_amd::fch::smi::{self, Pending, source};
    use fstart_driver_amd::psp::Variant;
    use fstart_driver_amd::psp::command::SmmInfo;
    use fstart_driver_amd::psp::einj::RasEinj;
    use fstart_driver_amd::psp::mailbox::{Mailbox, MmioTransport};
    use fstart_smm::SmmContext;

    #[inline(always)]
    pub fn enter_cpu(ctx: &mut SmmContext<'_>, _: &Config, policy: &Policy) {
        ras::enter(policy, ctx.cpu(), fstart_driver_amd::cpu::Silicon::Gn);
    }

    pub fn handle(ctx: &mut SmmContext<'_>, config: &Config) {
        handle_with(ctx, config, &Policy::OS_FIRST, ras::no_bmc);
    }

    #[inline(always)]
    pub fn handle_with(
        ctx: &mut SmmContext<'_>,
        config: &Config,
        policy: &Policy,
        bmc: impl FnMut(&Event<'_>, Tsc) -> Delivery,
    ) {
        // The RAS work needs only the FCH's ACPI MMIO (and the board's
        // BMC ports): Brh, without a low ECAM, runs it as well.
        let first = ctx.first_owner();
        let work = |fch: &SmmFch| {
            ras::own(policy, fch.acpi(), first, || ctx.cpus_held(), bmc);
            dispatch(fch, config);
        };
        if config.ecam_base == 0 {
            crate::smm::with_fch_mmio(work);
        } else {
            crate::smm::with_fch(u64::from(config.ecam_base), work);
        }
    }

    fn dispatch(fch: &SmmFch, config: &Config) {
        smi::dispatch(
            fch.acpi(),
            fch.io(),
            &config.ports,
            smi::APM_CNT,
            &Handler { fch, config },
        );
        // After the SMI's end: the PSP may send its next request.
        smm_psp::release();
    }

    struct Handler<'a> {
        fch: &'a SmmFch,
        config: &'a Config,
    }

    impl Handler<'_> {
        fn report(&self) -> *mut Report {
            self.config.report as *mut Report
        }
    }

    impl smi::Handler for Handler<'_> {
        fn command(&self, command: u8) {
            if command == sw::PSP_SMM_INFO {
                psp(self.config, &self.fch.timer, self.report());
            } else if let Some(notify) = self.config.sleep_notify
                && notify.states(command) == Some((5, 3))
            {
                // SAFETY: the board owns this KCS channel and the SMM
                // owner only reports if the OS left the channel idle.
                unsafe { notify.report(command, self.fch.timer) };
            }
        }

        fn sources(&self, pending: &Pending) {
            if pending.has(source::PSP) {
                let command = smm_psp::answer(self.fch.acpi(), pending);
                let report = self.report();
                // SAFETY: the report the installer placed in reserved
                // firmware DRAM; only this handler writes it.
                unsafe {
                    let requests = &raw mut (*report).p2c_requests;
                    write32(requests, read32(requests).wrapping_add(1));
                    write32(&raw mut (*report).p2c_command, command);
                }
            }
        }

        /// Not routed: the OS owns ACPI.
        fn power_button(&self) {}

        /// Not routed: the OS owns ACPI and the FCH enters S5 itself.
        fn sleep(&self, _: u8) {}
    }

    /// SmmInfo, the reserved descriptors zeroed as the RS donors send it
    /// (sp5 `reports/PSP_SMM_ABI.md` §2), then RasEinj ENABLE with the SMM
    /// flag if the board publishes EINJ. Once per boot.
    #[inline(never)]
    fn psp(config: &Config, timer: &Tsc, report: *mut Report) {
        // SAFETY: the PSP BAR the boot flow mapped below 4 GiB.
        let mailbox = Mailbox::new(
            unsafe { MmioTransport::new_at(config.psp_bar.into(), config.psp_c2p_offset.into()) },
            Variant::Gn,
        );
        let Some(registered) = smm_psp::register(&mailbox, timer, |info| SmmInfo {
            reserved: Default::default(),
            ..info
        }) else {
            return;
        };
        // SAFETY: as in `sources`.
        unsafe {
            write32(
                &raw mut (*report).smm_info,
                crate::smm::status::of(registered),
            )
        };
        if registered.is_err() || !config.einj {
            return;
        }
        // SAFETY: SmmInfo registered the C2P page; the rendezvous owner.
        let enabled = unsafe { smm_psp::send(&mailbox, timer, RasEinj::ENABLE) };
        // SAFETY: as in `sources`.
        unsafe { write32(&raw mut (*report).einj, crate::smm::status::of(enabled)) };
    }
}
