// SPDX-License-Identifier: MIT OR Apache-2.0
use super::init::Context;
use crate::silicon::Step;
use fstart_driver_amd::{
    fch::huashan::client::{self, Die, Policy, Wake, sata},
    smu::SmuMessages,
};

fn die(ctx: &Context) -> Result<Die, &'static str> {
    Die::try_from(ctx.identity.revision).step("FCH version")
}

pub(super) fn reset(
    ctx: &Context,
    smu: &impl SmuMessages,
    policy: &Policy<'_>,
) -> Result<(), &'static str> {
    die(ctx)?
        .reset(&ctx.fch, smu, policy, Wake::Normal)
        .step("FCH reset")
}

pub(super) fn environment(
    ctx: &Context,
    smu: &impl SmuMessages,
    policy: &Policy<'_>,
) -> Result<sata::Active, &'static str> {
    die(ctx)?
        .environment(&ctx.fch, smu, policy)
        .step("FCH environment")
}

pub(super) fn late(ctx: &Context, policy: &Policy<'_>, active: &sata::Active) {
    if !client::late(&ctx.fch, active, policy) {
        fstart_log::warn!("fch: a SATA port without a drive didn't stop");
    }
}
