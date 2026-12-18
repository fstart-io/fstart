// SPDX-License-Identifier: MIT OR Apache-2.0
//! Framework's host commands (`board_host_command.h` of the Framework EC,
//! `zephyr/program/framework`) the firmware sends at boot and at the OS's
//! ACPI-mode switch. Framework's NPCX ECs map the memory map at
//! [`MEMMAP`], not at the Chromebooks' [`crate::MEMMAP`].
#[cfg(feature = "acpi")]
pub mod acpi;

use crate::{Ec, Error, Io};
use fstart_core::services::Timer;

/// The memory map's I/O port (`CONFIG_ESPI_PERIPHERAL_ACPI_SHM_REGION_PORT_NUM`);
/// Framework's own bytes follow at +0x100.
pub const MEMMAP: u16 = 0xE00;

/// `EC_CMD_NON_ACPI_NOTIFY`: the system runs without ACPI. The EC marks the
/// APU ready and applies the SoC power limits only after it.
pub const NON_ACPI_NOTIFY: u16 = 0x3E07;
/// `EC_CMD_DIAGNOSIS`: a POST diagnosis code for the EC's diagnostic LEDs.
pub const DIAGNOSIS: u16 = 0x3E0B;
/// `EC_CMD_ACPI_NOTIFY`: the OS switched to ACPI mode. The EC enables its
/// SCI 250 ms later and, on the Laptop 16, resets the input modules.
pub const ACPI_NOTIFY: u16 = 0x3E10;
/// `CODE_PORT80_COMPLETE`: the firmware finished POST.
const BIOS_COMPLETE: u8 = 0xFF;

/// The mode the OS runs the EC in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Before the OS's ACPI enable, and after its ACPI disable.
    NonAcpi,
    Acpi,
}

impl Mode {
    const fn command(self) -> u16 {
        match self {
            Self::NonAcpi => NON_ACPI_NOTIFY,
            Self::Acpi => ACPI_NOTIFY,
        }
    }
}

impl<I: Io> Ec<I> {
    /// Tell the EC the system runs in `mode`. At boot that is
    /// [`Mode::NonAcpi`]: without it the EC never applies the SoC's power
    /// limits.
    pub fn framework_mode(&mut self, mode: Mode, timer: &impl Timer) -> Result<(), Error> {
        self.command(mode.command(), 0, &[], &mut [], timer)
            .map(|_| ())
    }

    /// [`Self::framework_mode`] from the SMI handler of the OS's ACPI-mode
    /// switch: never waits out an OS command in flight
    /// ([`Self::short_set_mask`]).
    pub fn short_framework_mode(
        &mut self,
        mode: Mode,
        delay_us: impl FnMut(u32),
    ) -> Result<(), Error> {
        self.short_write(mode.command(), &[], delay_us)
    }

    /// Tell the EC the firmware finished POST, right before the payload.
    pub fn framework_bios_complete(&mut self, timer: &impl Timer) -> Result<(), Error> {
        self.command(DIAGNOSIS, 0, &[BIOS_COMPLETE], &mut [], timer)
            .map(|_| ())
    }
}
