// SPDX-License-Identifier: MIT OR Apache-2.0
//! The FCH ACPI-mode, sleep and power-button SMI handling, with Phoenix's
//! index registers saved around it; the lotus has no SMI sources of its
//! own. At the OS's ACPI-mode switch the EC learns of it
//! (`EC_CMD_ACPI_NOTIFY` / `EC_CMD_NON_ACPI_NOTIFY`).
use fstart_core::services::Timer;
use fstart_platform_amd::smm::{SmmConfig, SmmContext, preserving_indices};

fn smi_handler(ctx: &mut SmmContext<'_>, config: &SmmConfig) {
    preserving_indices(config.ecam_base, || {
        fstart_platform_amd::smm::handle_with_acpi(
            ctx,
            config,
            |_, _| {},
            |fch, acpi| {
                // An EC that doesn't answer leaves the OS's switch as it is.
                let _ = crate::ec::acpi_mode(acpi, |us| fch.timer.delay_us(us.into()));
            },
        )
    });
}

fstart_platform_amd::smm::smm_bin!(handler: smi_handler);
