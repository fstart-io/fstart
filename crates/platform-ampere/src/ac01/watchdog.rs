//! The SBSA generic watchdog TF-A arms before it enters BL33: the machine
//! resets unless BL33 stops it (5 minutes by default, a board setting).

use super::memory::WATCHDOG_CONTROL_BASE;
use fstart_core::mmio::MmioReadWrite;
use tock_registers::interfaces::{ReadWriteable, Readable};
use tock_registers::{register_bitfields, register_structs};

register_bitfields![u32,
    /// Watchdog Control and Status (0x00, 32 bit).
    WCS [
        EN OFFSET(0) NUMBITS(1) [],
    ],
];

register_structs! {
    Control {
        (0x00 => wcs: MmioReadWrite<u32, WCS::Register>),
        (0x04 => @END),
    }
}

/// Stop the watchdog. Call right before the payload starts, so that a hang
/// in this stage still resets the machine and counts as a failed boot.
pub fn stop() {
    // SAFETY: the SoC's peripherals are mapped, and only this core runs.
    let control = unsafe { &*(WATCHDOG_CONTROL_BASE as *const Control) };
    if control.wcs.is_set(WCS::EN) {
        control.wcs.modify(WCS::EN::CLEAR);
        fstart_log::info!("ac01: boot watchdog stopped");
    }
}
