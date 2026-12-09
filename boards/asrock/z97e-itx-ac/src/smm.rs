// SPDX-License-Identifier: MIT OR Apache-2.0
//! Lynx Point APMC/ACPI, TCO and GPE handling, plus the Super I/O's S3 DRAM
//! power switch on S3 entry.

use fstart_platform_intel::{haswell::SmmConfig, smm::SmmContext};

/// `SLP_TYP` decoded as the ACPI sleep state.
const S3: u8 = 3;

fn handler(_: &mut SmmContext<'_>, c: &SmmConfig) {
    // SAFETY: only the permanent SMM rendezvous owner calls this function.
    unsafe {
        c.dispatch(|p| {
            if p.sleep == Some(S3) {
                crate::superio::prepare_s3();
            }
            Ok(())
        })
    };
}

fstart_platform_intel::smm::smm_bin!(handler: handler);
