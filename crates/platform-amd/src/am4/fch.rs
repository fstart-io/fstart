// SPDX-License-Identifier: MIT OR Apache-2.0
//! The client Huashan FCH's phases at the points of the flow the vendor
//! firmware runs them.
use super::init::Context;
use crate::silicon::Step;
use fstart_driver_amd::{
    fch::huashan::client::{self, Die, Policy, Wake, sata},
    smu::SmuMessages,
};

fn die(ctx: &Context) -> Result<Die, &'static str> {
    Die::try_from(ctx.identity.revision).step("FCH version")
}

/// The reset tasks that need the SMU: SATA, LPC, eSPI and USB.
pub(super) fn reset(
    ctx: &Context,
    smu: &impl SmuMessages,
    policy: &Policy<'_>,
) -> Result<(), &'static str> {
    die(ctx)?
        .reset(&ctx.fch, smu, policy, Wake::Normal)
        .step("FCH reset")
}

/// The environment tasks; the SATA controllers that stay on.
pub(super) fn environment(
    ctx: &Context,
    smu: &impl SmuMessages,
    policy: &Policy<'_>,
) -> Result<sata::Active, &'static str> {
    die(ctx)?
        .environment(&ctx.fch, smu, policy)
        .step("FCH environment")
}

/// The late tasks, before the OS.
pub(super) fn late(ctx: &Context, policy: &Policy<'_>, active: &sata::Active) {
    if !client::late(&ctx.fch, active, policy) {
        fstart_log::warn!("fch: a SATA port without a drive didn't stop");
    }
}
