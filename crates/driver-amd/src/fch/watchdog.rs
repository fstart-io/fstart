// SPDX-License-Identifier: MIT OR Apache-2.0
//! Embedded FCH watchdog (Linux sp5100_tco's eFCH layout). Never enable
//! decode: PMx00[7] can also start the timer. Leave timing and decode for
//! the OS, and preserve the sticky indication that the watchdog fired.
use super::{
    FchHw,
    acpimmio::{self, Decode, PM_DECODE},
};
use crate::window::Window;
use tock_registers::{interfaces::Readable, register_bitfields};

const PRIMARY: u32 = 0xfeb0_0000;
const ALIAS: u32 = super::ACPI_MMIO + 0xb00;
register_bitfields![u32,
    /// Watchdog control at +0x00 (32-bit).
    Control [
        RUN OFFSET(0) NUMBITS(1) [],
        FIRED OFFSET(1) NUMBITS(1) [],
        TRIGGER OFFSET(7) NUMBITS(1) []
    ]
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stopped {
    pub running: bool,
    pub fired: bool,
}

/// Stop an inherited timer on the primary embedded FCH. `None` means no
/// accessible watchdog or a failed readback. Call while the BSP owns FCH.
pub fn stop_inherited(fch: &impl FchHw) -> Option<Stopped> {
    if fch.bus() != 0 || !acpimmio::mmio_enabled(fch.acpi()) {
        return None;
    }
    let decode = fch.acpi().at(PM_DECODE).extract();
    if decode.get() == u32::MAX {
        return None;
    }
    let address = if decode.is_set(Decode::WATCHDOG) {
        PRIMARY
    } else {
        ALIAS
    };
    let mmio = fch.mmio();
    let old = mmio.read32(address);
    if old == u32::MAX {
        return None;
    }
    let running = Control::RUN.is_set(old);
    if running {
        // FIRED is W1C and TRIGGER is a strobe; don't echo either bit.
        let mask = Control::RUN::CLEAR + Control::FIRED::CLEAR + Control::TRIGGER::CLEAR;
        mmio.write32(address, mask.modify(old));
        if Control::RUN.is_set(mmio.read32(address)) {
            return None;
        }
    }
    Some(Stopped {
        running,
        fired: Control::FIRED.is_set(old),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fch::{
        ACPI_MMIO,
        acpimmio::{IsaControl, PM_ISA_CONTROL},
        testing::{Space, World},
    };

    #[test]
    fn stop_never_enables_decode_clears_fired_or_pets_timer() {
        let world = World::default();
        assert_eq!(stop_inherited(&world.fch()), None);
        assert!(world.writes().is_empty());
        world.set(
            Space::Mmio,
            ACPI_MMIO + PM_ISA_CONTROL.offset,
            4,
            IsaControl::MMIO_EN::SET.value,
        );
        for (decode, address) in [(0, ALIAS), (Decode::WATCHDOG::SET.value, PRIMARY)] {
            world.clear_log();
            world.set(Space::Mmio, ACPI_MMIO + PM_DECODE.offset, 4, decode);
            world.set(Space::Mmio, address, 4, 0x87);
            assert_eq!(
                stop_inherited(&world.fch()),
                Some(Stopped {
                    running: true,
                    fired: true
                })
            );
            assert_eq!(world.writes().as_slice(), [(Space::Mmio, address, 4, 4)]);
        }
    }
}
