// SPDX-License-Identifier: MIT OR Apache-2.0
//! SMM on AM4: the FCH's ACPI mode, sleep and power button as on every SoC,
//! and the PSP's SMM info and requests ([`crate::smm::PspService`]).
use crate::smm::{Pending, PspService, SmmConfig, SmmContext, SmmFch, handle_with_psp};
use fstart_driver_amd::psp::{Variant, client};

/// The handler of a board without SMI sources of its own.
pub fn handle(ctx: &mut SmmContext<'_>, config: &SmmConfig<PspService>) {
    handle_with(ctx, config, |_, _| {});
}

/// The handler of a board with SMI `sources` of its own.
pub fn handle_with(
    ctx: &mut SmmContext<'_>,
    config: &SmmConfig<PspService>,
    sources: impl Fn(&SmmFch, &Pending),
) {
    handle_with_psp(ctx, config, Variant::Client, client::smm_info, sources);
}
