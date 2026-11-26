// SPDX-License-Identifier: MIT OR Apache-2.0
//! The host side of MSI V241's AST2600 management. The BMC and ABL still
//! own eSPI setup, thermal/fan control and their own watchdogs.
use crate::{KCS_PORT, KCS_SPACING};
use fstart_core::task;
use fstart_driver_amd::window::Window;
use fstart_driver_amd::{
    ccx::tsc::Tsc,
    fch::{
        FchHw,
        acpimmio::{PM_S5_RESET_STATUS, S5ResetStatus},
        early::{self, PowerFailure},
        watchdog,
    },
};
use fstart_driver_ipmi::{RestorePolicy, kcs::Kcs};
use tock_registers::interfaces::Readable;

/// Run once on the BSP, before SMM or any OS driver can use KCS.
/// MSI's Turin PEI clears inherited running OS-load watchdogs. For
/// both halves, report BIOS S0 and honor the BMC's AC restore policy.
/// No Chassis Control or changes to BMC-persisted policy.
pub fn early(fch: &impl FchHw<Timer = Tsc>, clear_os_load: bool) {
    // Do not depend on BMC availability for the host timer policy. Leave
    // the sticky reset reason for diagnostics and the OS; no fan changes.
    match watchdog::stop_inherited(fch) {
        Some(status) => {
            if status.fired {
                fstart_log::warn!("S4056: FCH watchdog fired before boot");
            }
            if status.running {
                fstart_log::info!("S4056: stopped inherited FCH watchdog");
            }
        }
        None => fstart_log::debug!("S4056: no accessible FCH watchdog stop confirmation"),
    }
    let reset = fch.acpi().at(PM_S5_RESET_STATUS).get();
    if reset != u8::MAX && S5ResetStatus::THERMAL_TRIP.is_set(reset) {
        fstart_log::warn!("S4056: FCH reports a previous thermal trip");
    }
    // SAFETY: both V241 APCBs decode these KCS ports; BSP-only while the
    // link is still firmware-owned. A busy channel is left alone.
    let mut kcs = unsafe { Kcs::new(KCS_PORT, KCS_SPACING, *fch.timer()) }.with_poll_budget(5_000);
    if !kcs.idle() {
        fstart_log::warn!("S4056: KCS busy; preserving BMC policy");
        return;
    }
    match task::block_on(kcs.self_test()) {
        Ok([0x55, _]) => {}
        Ok([status, detail]) => {
            fstart_log::warn!(
                "S4056: BMC self-test {:#x}/{:#x}; preserving BMC policy",
                status,
                detail
            );
            return;
        }
        Err(_) => {
            fstart_log::warn!("S4056: BMC self-test unavailable; preserving BMC policy");
            return;
        }
    }
    if clear_os_load {
        match task::block_on(kcs.stop_inherited_os_load_watchdog()) {
            Ok(true) => fstart_log::info!("S4056: stopped inherited OS-load watchdog"),
            Ok(false) => {}
            Err(_) => {
                fstart_log::warn!("S4056: BMC watchdog status unavailable");
                return;
            }
        }
    }
    match task::block_on(kcs.chassis_status()) {
        Ok(status) => {
            let plan = match status.restore_policy() {
                RestorePolicy::Off => Some(PowerFailure::Off),
                RestorePolicy::On => Some(PowerFailure::On),
                RestorePolicy::Previous => Some(PowerFailure::Previous),
                RestorePolicy::Unknown => None,
            };
            if let Some(plan) = plan {
                early::set_power_failure_state(fch, plan);
            }
        }
        Err(_) => {
            fstart_log::warn!("S4056: AC restore policy unavailable; keeping inherited FCH policy");
            return;
        }
    }
    match kcs.set_acpi_power_state(0, 0) {
        Ok(()) => {}
        // MSI's OpenBMC has no `Control.Power.ACPIPowerState` object; its
        // ipmid answers Unspecified Error ("No Object has implemented the
        // interface"). The BMC took the request; it just keeps no state.
        Err(fstart_driver_ipmi::Error::Completion(0xff)) => {
            fstart_log::debug!("S4056: BMC keeps no ACPI power state");
        }
        Err(fstart_driver_ipmi::Error::Completion(cc)) => {
            fstart_log::warn!("S4056: BMC refused S0/D0: completion {:#x}", cc);
        }
        Err(_) => fstart_log::warn!("S4056: BMC did not acknowledge S0/D0"),
    }
}
