// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::smm::{Pending, PspLink, SmmConfig, SmmContext, SmmFch, handle_with_psp};
use fstart_driver_amd::psp::{Variant, client};

pub fn handle(ctx: &mut SmmContext<'_>, config: &SmmConfig<PspLink>) {
    handle_with(ctx, config, |_, _| {});
}

pub fn handle_with(
    _ctx: &mut SmmContext<'_>,
    config: &SmmConfig<PspLink>,
    sources: impl Fn(&SmmFch, &Pending),
) {
    handle_with_psp(config, Variant::Client, client::smm_info, sources);
}
