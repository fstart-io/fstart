// SPDX-License-Identifier: MIT OR Apache-2.0
//! The SMI handler: Sunrise Point's, on processors that keep the lock on SMM
//! code in the Ubox of each socket.

use super::Lewisburg;
use crate::sunrise_point::smi;
use fstart_arch::x86::cpu::intel::smm::SmiControl;
use fstart_pci::{cf8, ecam::EcamDevice};
use tock_registers::{LocalRegisterCopy, register_bitfields};

register_bitfields![u32,
    /// `SMM_FEATURE_CONTROL`, offset 0x7c (32-bit) of a Ubox's second
    /// function. Only writable in SMM.
    SmmFeatureControl [
        LOCK OFFSET(0) NUMBITS(1) [],
        /// Fetching code from outside the SMRRs in SMM is a machine check.
        CODE_CHECK OFFSET(2) NUMBITS(1) []
    ]
];
const SMM_FEATURE_CONTROL: u8 = 0x7c;
const UBOX_FUNCTION: (u8, u8) = (8, 1);
const UBOX_ID: (u16, u16) = (0x8086, 0x2015);

/// The buses with a Ubox, one for each socket.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct Uboxes {
    buses: [u8; 2],
    count: u8,
}

/// `None` unless there is one on each of `buses`.
pub(super) fn uboxes(buses: impl Iterator<Item = u8>) -> Option<Uboxes> {
    let mut found = Uboxes::default();
    for bus in buses {
        let device = EcamDevice::new(bus, UBOX_FUNCTION.0, UBOX_FUNCTION.1);
        if (device.vendor_id(), device.device_id()) != UBOX_ID {
            return None;
        }
        *found.buses.get_mut(usize::from(found.count))? = bus;
        found.count += 1;
    }
    (found.count != 0).then_some(found)
}

/// What the ramstage leaves the handler, which is built separately.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HandlerConfig {
    smi: smi::Config,
    ubox: Uboxes,
}

/// Whether SMM runs no code but its own on every socket from now on.
fn lock_code(ubox: &Uboxes) -> bool {
    let wanted = SmmFeatureControl::CODE_CHECK::SET + SmmFeatureControl::LOCK::SET;
    let buses = ubox.buses.get(..usize::from(ubox.count));
    buses.is_some_and(|buses| {
        !buses.is_empty()
            && buses.iter().all(|bus| {
                let (device, function) = UBOX_FUNCTION;
                // SAFETY: the SMI handler owns configuration space; the installer found
                // the Ubox there.
                let read = || unsafe {
                    LocalRegisterCopy::<u32, SmmFeatureControl::Register>::new(cf8::read32(
                        *bus,
                        device,
                        function,
                        SMM_FEATURE_CONTROL,
                    ))
                };
                let mut control = read();
                if !control.is_set(SmmFeatureControl::LOCK) {
                    control.modify(wanted);
                    // SAFETY: as above.
                    unsafe {
                        cf8::write32(*bus, device, function, SMM_FEATURE_CONTROL, control.get());
                    }
                }
                let locked = read();
                // An absent function reads as all ones.
                locked.get() != u32::MAX && locked.matches_all(wanted)
            })
    })
}

/// Handle an SMI, on the one processor that won the rendezvous.
#[inline(always)]
pub fn handle(_context: &mut fstart_smm::SmmContext<'_>, config: &HandlerConfig) {
    // SAFETY: the installer bound the controller with this configuration,
    // which the OS cannot reach.
    let Ok(controller) = (unsafe { smi::Controller::from_config(config.smi) }) else {
        fstart_arch::x86::boot::halt()
    };
    if !lock_code(&config.ubox) {
        fstart_arch::x86::boot::halt();
    }
    controller.handle();
}

impl SmiControl for Lewisburg {
    type EnableState = smi::EnableState;
    type HandlerConfig = HandlerConfig;

    fn smm_handler_config(&self) -> HandlerConfig {
        HandlerConfig {
            smi: self.smi_controller().smm_handler_config(),
            ubox: self.ubox,
        }
    }
    fn set_acpi_mode(&self, enabled: bool) {
        self.smi_controller().set_acpi_mode(enabled);
    }
    fn quiesce_for_relocation(&self, clear_wake_status: bool) -> smi::EnableState {
        self.smi_controller()
            .quiesce_for_relocation(clear_wake_status)
    }
    fn enable_permanent_smi(&self, previous: smi::EnableState, clear_wake_status: bool) {
        self.smi_controller()
            .enable_permanent_smi(previous, clear_wake_status);
    }
    fn lock_permanent_smi(&self) -> bool {
        self.smi_controller().lock_permanent_smi()
    }
}
