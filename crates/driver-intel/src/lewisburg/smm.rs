// SPDX-License-Identifier: MIT OR Apache-2.0
//! The SMI handler: Sunrise Point's, on processors that keep the lock on SMM
//! code in the Ubox of each socket.

use super::Lewisburg;
use crate::{skylake_sp::ubox::Uboxes, sunrise_point::smi};
use fstart_arch::x86::cpu::intel::smm::SmiControl;

/// What the ramstage leaves the handler, which is built separately.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HandlerConfig {
    smi: smi::Config,
    uboxes: Uboxes,
}

/// What handles SMIs, once PCI is enumerated.
pub(super) struct Smi {
    pub(super) controller: smi::Controller,
    pub(super) uboxes: Uboxes,
}

/// Handle an SMI, on the one processor that won the rendezvous.
#[inline(always)]
pub fn handle(_context: &mut fstart_smm::SmmContext<'_>, config: &HandlerConfig) {
    // SAFETY: the installer bound the controller with this configuration,
    // which the OS cannot reach.
    let Ok(controller) = (unsafe { smi::Controller::from_config(config.smi) }) else {
        fstart_arch::x86::boot::halt()
    };
    // SAFETY: this is the SMI handler; the ramstage found the Uboxes.
    if !unsafe { config.uboxes.lock_code() } {
        fstart_arch::x86::boot::halt();
    }
    controller.handle();
}

impl SmiControl for Lewisburg {
    type EnableState = smi::EnableState;
    type HandlerConfig = HandlerConfig;

    fn smm_handler_config(&self) -> HandlerConfig {
        let Smi { controller, uboxes } = self.smi();
        HandlerConfig {
            smi: controller.smm_handler_config(),
            uboxes: *uboxes,
        }
    }
    fn set_acpi_mode(&self, enabled: bool) {
        self.smi().controller.set_acpi_mode(enabled);
    }
    fn quiesce_for_relocation(&self, clear_wake_status: bool) -> smi::EnableState {
        self.smi()
            .controller
            .quiesce_for_relocation(clear_wake_status)
    }
    fn enable_permanent_smi(&self, previous: smi::EnableState, clear_wake_status: bool) {
        self.smi()
            .controller
            .enable_permanent_smi(previous, clear_wake_status);
    }
    fn lock_permanent_smi(&self) -> bool {
        self.smi().controller.lock_permanent_smi()
    }
}
