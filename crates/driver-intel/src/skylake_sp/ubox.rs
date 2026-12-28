// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Ubox of a socket, which holds the lock on the code SMM may run.

use super::{SOCKETS, Skylake};
use crate::xeon_sp::XeonSp;
use fstart_core::services::ServiceError;
use fstart_pci::cf8;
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
/// Its second function, by device and function.
pub(super) const FUNCTION: (u8, u8) = (8, 1);
const ID: (u16, u16) = (0x8086, 0x2015);

/// The Uboxes of all sockets, for the SMI handler, which is built separately
/// and gets this from the ramstage.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Uboxes {
    buses: [u8; SOCKETS],
    count: u8,
}

impl XeonSp<Skylake> {
    /// The Uboxes, if every socket's answers.
    pub fn uboxes(&self) -> Result<Uboxes, ServiceError> {
        let mut found = Uboxes {
            buses: [0; SOCKETS],
            count: 0,
        };
        let sockets = self.topology().sockets();
        for (bus, socket) in found.buses.iter_mut().zip(sockets) {
            let ubox = &socket.uncore.ubox;
            if (ubox.vendor_id(), ubox.device_id()) != ID {
                fstart_log::error!("socket {}: no Ubox", socket.id);
                return Err(ServiceError::HardwareError);
            }
            *bus = ubox.bus();
            found.count += 1;
        }
        Ok(found)
    }
}

impl Uboxes {
    /// Whether SMM runs no code but its own on every socket from now on.
    ///
    /// # Safety
    /// The caller is the SMI handler, and `self` came from
    /// [`XeonSp::uboxes`].
    pub(crate) unsafe fn lock_code(&self) -> bool {
        let buses = self.buses.get(..usize::from(self.count));
        buses.is_some_and(|buses| {
            // SAFETY: the caller's contract.
            !buses.is_empty() && buses.iter().all(|bus| unsafe { lock_code(*bus) })
        })
    }
}

/// Lock the Ubox on `bus`, and return whether it is locked as it should be.
///
/// # Safety
/// The caller is the SMI handler, and there is a Ubox on `bus`.
unsafe fn lock_code(bus: u8) -> bool {
    let wanted = SmmFeatureControl::CODE_CHECK::SET + SmmFeatureControl::LOCK::SET;
    let (device, function) = FUNCTION;
    // SAFETY: the caller's contract; the SMI handler owns configuration space.
    let read = || unsafe {
        LocalRegisterCopy::<u32, SmmFeatureControl::Register>::new(cf8::read32(
            bus,
            device,
            function,
            SMM_FEATURE_CONTROL,
        ))
    };
    let mut control = read();
    if !control.is_set(SmmFeatureControl::LOCK) {
        control.modify(wanted);
        // SAFETY: as above.
        unsafe { cf8::write32(bus, device, function, SMM_FEATURE_CONTROL, control.get()) };
    }
    let locked = read();
    // An absent function reads as all ones.
    locked.get() != u32::MAX && locked.matches_all(wanted)
}
