// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Framework EC (NPCX, Zephyr) on eSPI: ChromeEC host commands through
//! its memory map at 0xE00. What the firmware tells it: at boot that the
//! system runs without ACPI (so it applies the SoC power limits), the end
//! of POST before the payload, and the OS's ACPI-mode switches from SMM.
use fstart_core::services::Timer;
use fstart_driver_chromeec::framework::{MEMMAP, Mode};
use fstart_driver_chromeec::{Ec, Error, NativeIo};

fn ec() -> Result<Ec<NativeIo>, Error> {
    // SAFETY: the eSPI decodes of the EC's ports are the FCH's; the stage
    // and the SMI handler are the EC's only firmware clients, and both
    // run on one CPU at a time.
    Ec::discover_at(unsafe { NativeIo::new() }, MEMMAP)
}

/// At boot, once eSPI decodes the EC: the system runs without ACPI.
/// Without it the EC never marks the APU ready nor applies its power
/// limits.
pub fn boot(timer: &impl Timer) -> Result<(), Error> {
    ec()?.framework_mode(Mode::NonAcpi, timer)
}

/// Right before the payload: POST is complete.
pub fn bios_complete(timer: &impl Timer) -> Result<(), Error> {
    ec()?.framework_bios_complete(timer)
}

/// The OS switched ACPI mode (`acpi`: on): the EC enables its SCI (and
/// resets the input modules) or goes back to non-ACPI mode. From the SMI
/// handler, which never waits out an OS command in flight.
pub fn acpi_mode(acpi: bool, delay_us: impl FnMut(u32)) -> Result<(), Error> {
    let mode = if acpi { Mode::Acpi } else { Mode::NonAcpi };
    ec()?.short_framework_mode(mode, delay_us)
}
