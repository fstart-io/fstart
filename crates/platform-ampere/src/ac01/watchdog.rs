//! The SBSA generic watchdog TF-A arms before it enters BL33: the machine
//! resets unless BL33 stops it (5 minutes by default, a board setting).

use super::memory::WATCHDOG_CONTROL_BASE;
use fstart_core::mmio::MmioBus;
use tock_registers::{Read, Write, register_bitfields, register_map};

register_bitfields![u32,
    /// Watchdog Control and Status (0x00, 32 bit).
    WCS [
        EN OFFSET(0) NUMBITS(1) [],
    ],
];

register_map! {
    #![bus(MmioBus)]
    control {
        0x00 => wcs: WCS::Register { Read, Write },
    },
}

use control::Interface as _;

/// Stop the watchdog. Call right before the payload starts, so that a hang
/// in this stage still resets the machine and counts as a failed boot.
pub fn stop() {
    // SAFETY: the SoC's peripherals are mapped, and only this core runs.
    let control = unsafe { control::Real::new(MmioBus::from_addr(WATCHDOG_CONTROL_BASE)) };
    if control.wcs().is_set(WCS::EN) {
        control.wcs().modify(WCS::EN::CLEAR);
        fstart_log::info!("ac01: boot watchdog stopped");
    }
}
