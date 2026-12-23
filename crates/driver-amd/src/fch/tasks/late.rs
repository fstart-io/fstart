//! The late (ReadyToBoot) HW ACPI task af70 (FCH_SP3 §3.3); also rerun by
//! SW SMI b4 after S3.

use crate::fch::acpimmio::{PM, PM_0B, PM_RESET_CONTROL1};
use crate::fch::irq;
use crate::fch::smi::{self, Route, source};
use crate::fch::{FchHw, uart};
use crate::fch::{Huashan, Sp3};
use crate::window::{Window, update};

/// af70. `extra_routes` are board PCI_INTR overrides written after the
/// generation's table (FCH_SP3 §9: the F0–F9 I2C/UART routes are board
/// policy).
pub fn hw_acpi<H: FchHw>(hw: &H, version: Sp3, extra_routes: &[(u8, u8)]) {
    let acpi = hw.acpi();
    prepare(acpi, 0, 1);
    irq::program(hw.io(), irq::routes(version));
    irq::program(hw.io(), extra_routes);
    // SCI level for GEVENTs 11 (ZP, SSP) and 19.
    let level = match version {
        Sp3::Huashan(Huashan::Gn) => 0x0008_0000,
        Sp3::Zp | Sp3::Huashan(Huashan::Ssp) => 0x0008_0800,
    };
    update::<u32, _>(acpi, smi::SCI_LEVEL.offset, 0, level);
    if version != Sp3::Zp {
        uart::set_legacy_decode(hw, 0);
    }
}

pub(crate) fn prepare(acpi: &impl Window, msg_cstate: u32, force_retry_clear: u8) {
    const MSG_CSTATE: u32 = 0x3f80_ff5f;
    // PMxA0 MsgCState: C-state message bits off.
    update::<u32, _>(acpi, PM + 0xA0, MSG_CSTATE, msg_cstate & MSG_CSTATE);
    // SLP_TYP write raises an SMI (the sleep handler, [`crate::fch::sx`]).
    smi::set_route(acpi, source::SLP_TYP, Route::Disabled);
    smi::set_route(acpi, source::SLP_TYP, Route::Smi);
    // ResetCtl1[SlpTypeControl] off until Sx entry; PMx0B[1:0] = 2.
    update::<u8, _>(acpi, PM_RESET_CONTROL1.offset, 0x20, 0);
    update::<u8, _>(acpi, PM_0B.offset, 0x03, 0);
    update::<u8, _>(acpi, PM_0B.offset, force_retry_clear, 0x02);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fch::model::fch;

    #[test]
    fn rome_late() {
        let hw = fch();
        hw_acpi(&hw, Sp3::Huashan(Huashan::Ssp), &[(0xf0, 0x0b)]);
        assert_eq!(hw.acpi.get(0x2b0, 4), 0x4);
        assert_eq!(hw.acpi.get(PM + 0x0b, 1), 0x2);
        assert_eq!(hw.io.at(0xc01, 0xf9), 0x0c);
        assert_eq!(hw.io.at(0xc01, 0xf0), 0x0b, "board override last");
        assert_eq!(hw.acpi.get(0x20c, 4), 0x80800);
        assert_eq!(hw.mmio.writes(), vec![(0xfedc_0020, 2, 0)]);
    }
}
