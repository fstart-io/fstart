// SPDX-License-Identifier: MIT OR Apache-2.0
//! Host side of ASRock Rack TURIN2D24TM3-2L+ AST2600 management.
use crate::{KCS_PORT, KCS_SPACING};
use fstart_core::task;
use fstart_driver_amd::{
    ccx::tsc::Tsc,
    fch::{
        FchHw,
        acpimmio::{PM_S5_RESET_STATUS, S5ResetStatus},
        early::{self, PowerFailure},
        watchdog,
    },
    window::Window,
};
use fstart_driver_ipmi::{RestorePolicy, kcs::Kcs};
use tock_registers::interfaces::Readable;

/// Run once on the BSP, before SMM or any OS driver can use KCS.
pub fn early(fch: &impl FchHw<Timer = Tsc>) {
    match watchdog::stop_inherited(fch) {
        Some(status) => {
            if status.fired {
                fstart_log::warn!("turin2d: FCH watchdog fired before boot");
            }
            if status.running {
                fstart_log::info!("turin2d: stopped inherited FCH watchdog");
            }
        }
        None => fstart_log::debug!("turin2d: no accessible FCH watchdog stop confirmation"),
    }
    let reset = fch.acpi().at(PM_S5_RESET_STATUS).get();
    if reset != u8::MAX && S5ResetStatus::THERMAL_TRIP.is_set(reset) {
        fstart_log::warn!("turin2d: FCH reports a previous thermal trip");
    }
    // SAFETY: eSPI opened `0xca2/4`; BSP-only while firmware owns the link.
    let mut kcs = unsafe { Kcs::new(KCS_PORT, KCS_SPACING, *fch.timer()) }.with_poll_budget(5_000);
    if let Err(status) = kcs.idle_or_status() {
        if status == u8::MAX {
            fstart_log::warn!("turin2d: KCS status unavailable (0xff); preserving BMC policy");
        } else {
            fstart_log::warn!(
                "turin2d: KCS busy (status={:#x}); preserving BMC policy",
                status
            );
        }
        return;
    }
    match task::block_on(kcs.self_test()) {
        Ok([0x55, _]) => {}
        Ok([status, detail]) => {
            fstart_log::warn!(
                "turin2d: BMC self-test {:#x}/{:#x}; preserving BMC policy",
                status,
                detail
            );
            return;
        }
        Err(_) => {
            fstart_log::warn!("turin2d: BMC self-test unavailable; preserving BMC policy");
            return;
        }
    }
    match task::block_on(kcs.stop_inherited_os_load_watchdog()) {
        Ok(true) => fstart_log::info!("turin2d: stopped inherited OS-load watchdog"),
        Ok(false) => {}
        Err(_) => {
            fstart_log::warn!("turin2d: BMC watchdog status unavailable");
            return;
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
            fstart_log::warn!("turin2d: AC restore policy unavailable");
            return;
        }
    }
    match kcs.set_acpi_power_state(0, 0) {
        Ok(()) => {}
        Err(fstart_driver_ipmi::Error::Completion(0xff)) => {
            fstart_log::debug!("turin2d: BMC keeps no ACPI power state");
        }
        Err(fstart_driver_ipmi::Error::Completion(cc)) => {
            fstart_log::warn!("turin2d: BMC refused S0/D0: completion {:#x}", cc);
        }
        Err(_) => fstart_log::warn!("turin2d: BMC did not acknowledge S0/D0"),
    }
}
