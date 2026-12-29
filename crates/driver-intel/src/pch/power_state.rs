// SPDX-License-Identifier: MIT OR Apache-2.0
//! Why this boot happens: the wake and reset status before anything clears it.

use super::pmc::{self, MemoryBootMode, PmcRegisters};
use crate::southbridge::pmio_ich::{PM_CONTROL, PM_STATUS};
use fstart_core::pio::PioRegister;
use fstart_pci::EcamDevice;
use tock_registers::{LocalRegisterCopy, interfaces::Readable};

#[derive(Debug, Clone, Copy)]
pub struct PowerState {
    pm1_status: u16,
    pm1_control: u32,
    reset: pmc::ResetState,
}
impl PowerState {
    pub fn mode(self) -> MemoryBootMode {
        let status = LocalRegisterCopy::<u16, PM_STATUS::Register>::new(self.pm1_status);
        let control = LocalRegisterCopy::<u32, PM_CONTROL::Register>::new(self.pm1_control);
        let gen_b = LocalRegisterCopy::<u32, pmc::GenPmconB::Register>::new(self.reset.gen_pmcon_b);
        let power_lost = gen_b.is_set(pmc::GenPmconB::POWER_FAIL)
            || gen_b.is_set(pmc::GenPmconB::SUSPEND_POWER_FAIL);
        MemoryBootMode::from_power_state(
            self.reset.gen_pmcon_a,
            !power_lost
                && status.is_set(PM_STATUS::WAKE)
                && control.read(PM_CONTROL::SLEEP_TYPE) == 5,
        )
    }
    pub fn pm1_status(self) -> u16 {
        self.pm1_status
    }
    pub fn pm1_control(self) -> u32 {
        self.pm1_control
    }
    pub fn reset_state(self) -> pmc::ResetState {
        self.reset
    }
}

/// Capture before any PM1 or reset-status acknowledgement, including before
/// SPI write-enable setup. This creates observations, not a memory-ready flag.
pub fn capture_power_state(pmc: &PmcRegisters) -> Result<PowerState, pmc::DecodeError> {
    let device = EcamDevice::new(0, 0x1f, 2);
    pmc::require_decodes(&device)?;
    Ok(PowerState {
        pm1_status: PioRegister::<u16, PM_STATUS::Register>::new(pmc::ACPI_BASE).get(),
        pm1_control: PioRegister::<u32, PM_CONTROL::Register>::new(pmc::ACPI_BASE + 4).get(),
        reset: pmc.capture_reset_state(&device)?,
    })
}
