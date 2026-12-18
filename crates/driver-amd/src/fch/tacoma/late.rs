// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the Tacoma FCH's vendor DXE does at ReadyToBoot (FchTacomaDxe
//! `FchInitLate`, the same executable on the Framework 16 and 13, and the
//! K11's; `silicon-dxe-smm/opus` §4), each its own step for the flow's
//! late hooks: the USB NBIF straps ([`usb_straps`]), PMxA0 ([`pm_a0`]),
//! and the ABL's memory-context-restore sign-off in CMOS bank 2
//! ([`memory_restore_signoff`], AmdMemRestoreDxe).
use crate::smn::{SmnAccess, SmnReg};
use crate::window::{Window, update};
use tock_registers::interfaces::{Readable, Writeable};

/// The NBIF straps of HC0, HC1, HC3 and HC4 (openSIL `FCH_USB*_NBIF_STRAP0`).
const USB_STRAPS: [u32; 4] = [0x1013_4600, 0x1013_4800, 0x1013_6600, 0x1013_6800];

/// ReadyToBoot (FchTacomaDxe `0x4449`): each USB function's strap +08h
/// \[26:24\] and +1Ch \[15:5\] cleared. Not publicly named.
pub fn usb_straps(smn: &impl SmnAccess) -> Result<(), super::usb::Error> {
    for base in USB_STRAPS {
        for (offset, keep) in [(0x08, !0x0700_0000), (0x1c, 0xffff_001f)] {
            let reg = smn.reg(SmnReg::<()>::new(base + offset));
            let value = reg.get();
            if value == u32::MAX {
                return Err(super::usb::Error::Unavailable);
            }
            reg.set(value & keep);
        }
    }
    Ok(())
}

/// PMxA0's bits the vendor keeps (FchTacomaDxe `0x45d3`); the others are
/// the board's `policy`, which the vendor builds from its FCH policy
/// (not yet recovered for any board: a board without it skips this).
pub const PM_A0_KEEP: u32 = 0xc07f_00a0;
pub fn pm_a0(acpi: &impl Window, policy: u32) {
    update::<u32, _>(
        acpi,
        crate::fch::acpimmio::PM + 0xa0,
        !PM_A0_KEEP,
        policy & !PM_A0_KEEP,
    );
}

/// CMOS bank 2 (72h/73h).
const BANK2: u16 = 0x72;
/// ReadyToBoot (AmdMemRestoreDxe `0x88b`): CMOS bank 2 index 0Dh bit 0
/// cleared, bit 2 set: the ABL may restore the memory context next boot.
pub fn memory_restore_signoff(io: &impl Window) {
    let byte = crate::fch::indexed_io::<_, ()>(io, BANK2, 0x0d);
    byte.set(byte.get() & !0x01 | 0x04);
}
