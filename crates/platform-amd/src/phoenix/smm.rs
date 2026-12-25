// SPDX-License-Identifier: MIT OR Apache-2.0
//! SMM on Phoenix: the PSP's SMM info and P2C mailbox (`crate::smm::psp`)
//! alongside the FCH's ACPI-mode, sleep and power-button SMI handling.
//!
//! Sending `SmmInfo` from the SMM handler on [`crate::smm::sw::PSP_SMM_INFO`]
//! places the 8 KiB P2C buffer (initialized with `p2c::READY`) and 4 KiB C2P
//! page in the handler's own SMRAM statics, passes the raw `SMM_MASK`, and
//! answers any P2C SMI the PSP raises (including during or after `BootDone`).
use fstart_driver_amd::fch::{smi, sx};

/// The FCH's SMI setup: the board's ACPI blocks and SMI command port
/// (PMx6A, which the FCH init programs; the FADT's SMI_CMD), fstart's ACPI
/// enable and disable values, and the sleep path through the SMU's
/// S3Entry ([`sx::Version::Tacoma`]): x86 leaves SLP_EN clear.
pub fn fch_smi(config: &super::Config) -> smi::Config {
    smi::Config {
        ports: config.fch.acpi.ports,
        command: config.fch.acpi.smi_command,
        acpi_enable: smi::ACPI_ENABLE,
        acpi_disable: smi::ACPI_DISABLE,
        gevents: 0,
        version: sx::Version::Tacoma,
    }
}

#[cfg(feature = "smm")]
pub use handler::{handle, handle_with_acpi};

#[cfg(feature = "smm")]
mod handler {
    use crate::smm::{
        Ecam, PspLink, PspService, SmmConfig, SmmContext, SmmFch, nv, psp as smm_psp, sw,
    };
    use fstart_driver_amd::ccx::tsc::Tsc;
    use fstart_driver_amd::fch::FchHw;
    use fstart_driver_amd::fch::smi::{self, Pending};
    use fstart_driver_amd::fch::sx;
    use fstart_driver_amd::psp::Variant;
    use fstart_driver_amd::psp::command::SmmInfo;
    use fstart_driver_amd::smu::Smu;

    /// The Phoenix SMI handler for a board without board-specific SMI hooks.
    pub fn handle(ctx: &mut SmmContext<'_>, config: &SmmConfig<PspService>) {
        handle_with_acpi(ctx, config, |_, _| {});
    }

    /// The Phoenix SMI handler with the board's `acpi_mode` callback (run
    /// after the FCH's ACPI-mode switch).
    pub fn handle_with_acpi(
        ctx: &mut SmmContext<'_>,
        config: &SmmConfig<PspService>,
        acpi_mode: impl Fn(&SmmFch, bool),
    ) {
        crate::smm::preserving_indices(config.ecam_base, || {
            crate::smm::with(config, |fch, smu| {
                let handler = Handler {
                    fch,
                    smu,
                    config,
                    acpi_mode,
                    cpus: || ctx.cpus_held(),
                };
                smi::dispatch(
                    fch.acpi(),
                    fch.io(),
                    &config.fch.ports,
                    config.fch.command,
                    &handler,
                );
                // After the SMI's end: the PSP may send its next request.
                smm_psp::release();
            });
        });
    }

    struct Handler<'a, A, C> {
        fch: &'a SmmFch,
        smu: Option<&'a Smu<Ecam, Tsc>>,
        config: &'a SmmConfig<PspService>,
        acpi_mode: A,
        /// [`SmmContext::cpus_held`].
        cpus: C,
    }

    impl<A: Fn(&SmmFch, bool), C: Fn() -> Option<(u32, u32)>> smi::Handler for Handler<'_, A, C> {
        fn command(&self, command: u8) {
            let fch = &self.config.fch;
            if command == sw::PSP_SMM_INFO {
                register_psp(&self.config.soc.psp, &self.fch.timer);
            } else if command == fch.acpi_enable || command == fch.acpi_disable {
                let enable = command == fch.acpi_enable;
                if enable {
                    // SAFETY: SMM owns D0F0xB8/BC (`crate::smm::with` restores the index).
                    let smn = unsafe { fstart_driver_amd::smn::Smn::new(Ecam) };
                    fstart_driver_amd::nbio::phx::enable_iohc_power_gating(&smn);
                }
                sx::acpi_mode(self.fch, &fch.ports, enable);
                (self.acpi_mode)(self.fch, enable);
            } else if let Some(bmc) = self.config.bmc {
                // SAFETY: the board's KCS ports; SMM owns the CPUs.
                unsafe { bmc.report(command, self.fch.timer) };
            }
        }

        fn sources(&self, pending: &Pending) {
            nv::answer(self.config.soc.nv.as_ref(), self.fch, &self.cpus, pending);
        }

        fn power_button(&self) {
            let fch = &self.config.fch;
            if !sx::sci_enabled(self.fch.io(), &fch.ports) {
                sx::power_button(self.fch, &fch.ports, fch.version, self.smu);
            }
        }

        fn sleep(&self, slp_typ: u8) {
            let fch = &self.config.fch;
            sx::enter(self.fch, &fch.ports, fch.version, slp_typ, self.smu, &[]);
        }
    }

    #[inline(never)]
    fn register_psp(link: &PspLink, timer: &Tsc) {
        let mailbox = (link.mailbox(Variant::Gn)).with_flags(crate::phoenix::PSP_FLAGS);
        link.answer_registration(&mailbox, timer, |info| {
            // The P2C mailbox reads ready in DRAM before the PSP learns
            // where it is.
            // SAFETY: SMM, ring 0, caching on.
            unsafe { fstart_arch::x86::writeback_invalidate_caches() };
            SmmInfo {
                reserved: Default::default(),
                ..info
            }
        });
    }
}
