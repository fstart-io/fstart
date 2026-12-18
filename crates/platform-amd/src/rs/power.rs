// SPDX-License-Identifier: MIT OR Apache-2.0
//! The late SMU boot sequence shared by the RS-family SoCs (Genoa, Siena,
//! Turin): feature enablement, FLL boot-time calibration, the APML
//! sync-flood policy, HSMP interrupts (`AmdNbioDxe` `InitializeSmu`) and
//! MPIO clock gating (`MPIO_ENABLE_CG`, `SmuMpioClockGatingRTBCallBack`).

use core::num::NonZeroU32;
use fstart_core::services::Timer;
use fstart_driver_amd::dxio::mpio::mailbox::{Error as MpioError, Mailbox};
use fstart_driver_amd::smn::SmnAccess;
use fstart_driver_amd::smu::{self, SmuMessages, late};

/// MPIO clock gating after the SMU features: the idle mailbox of the
/// primary NBIO, its SMN space and the enable arguments.
pub(crate) struct ClockGating<'a, S: SmnAccess> {
    pub mailbox: Mailbox,
    pub smn: &'a S,
    pub args: [u32; 3],
}

/// Late-init SMU feature masks and APML sync-flood policy.
pub(crate) struct LateSmu {
    pub features: u32,
    pub features_ext: u32,
    pub sync_flood_to_apml: bool,
}

/// The late-init SMU messages and, if `clock_gating` is given and feature
/// enablement succeeded, the MPIO clock gating. Runs before ACPI table
/// emission so CPPC MSRs are live when `_CPC` is built.
pub(crate) fn late_smu<S: SmnAccess>(
    prefix: &str,
    socket: u8,
    smu: &impl SmuMessages,
    policy: LateSmu,
    timer: &dyn Timer,
    clock_gating: Option<ClockGating<'_, S>>,
) {
    let features_ok = match late::enable_features(smu, policy.features, policy.features_ext, 0) {
        Ok(()) => {
            fstart_log::info!("{}: S{} SMU features enabled", prefix, socket);
            true
        }
        Err(err) => {
            warn_smu_error(prefix, "feature enable", err);
            false
        }
    };
    if let Err(err) = late::fll_btc(smu) {
        warn_smu_error(prefix, "FLL BTC", err);
    }
    if let Err(err) = late::set_sync_flood_to_apml(smu, policy.sync_flood_to_apml) {
        warn_smu_error(prefix, "SetSyncFloodToApml", err);
    }
    if let Err(err) = late::enable_hsmp_interrupts(smu) {
        warn_smu_error(prefix, "EnableHSMPInterrupts", err);
    }
    let Some(ClockGating {
        mut mailbox,
        smn,
        args,
    }) = clock_gating
    else {
        return;
    };
    if !features_ok {
        return;
    }
    let res = fstart_core::task::block_on(async {
        mailbox
            .wait_idle(smn, timer, NonZeroU32::new(1024).unwrap())
            .await?;
        mailbox.enable_clock_gating(smn, args, timer).await
    });
    match res {
        Ok(()) => fstart_log::info!("{}: S{} MPIO clock gating enabled", prefix, socket),
        Err(MpioError::Rejected(status)) => {
            fstart_log::warn!(
                "{}: S{} MPIO clock gating rejected ({:#x})",
                prefix,
                socket,
                status
            );
        }
        Err(_) => fstart_log::warn!("{}: S{} MPIO clock gating failed", prefix, socket),
    }
}

/// Log a rejected or timed-out SMU message.
pub(crate) fn warn_smu_error(prefix: &str, what: &str, err: smu::Error) {
    match err {
        smu::Error::Rejected(status) => {
            fstart_log::warn!("{}: SMU {} rejected ({:#x})", prefix, what, status);
        }
        smu::Error::BusyTimeout => fstart_log::warn!("{}: SMU {} busy timeout", prefix, what),
        smu::Error::CompletionTimeout => {
            fstart_log::warn!("{}: SMU {} completion timeout", prefix, what);
        }
        smu::Error::Unavailable => fstart_log::warn!("{}: SMU unavailable", prefix),
    }
}
