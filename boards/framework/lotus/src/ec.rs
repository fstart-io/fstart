// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Framework EC (NPCX, Zephyr) on eSPI: ChromeEC host commands through
//! its memory map at 0xE00. What the firmware tells it: at boot that the
//! system runs without ACPI (so it applies the SoC power limits), its SCI and
//! wake host-event masks, the end of POST before the payload, and the OS's
//! ACPI-mode switches from SMM.
use crate::bay::Detected;
use fstart_core::services::Timer;
use fstart_driver_chromeec::framework::{Ec, Events, Mode};
use fstart_driver_chromeec::{Error, HostEvent, NativeIo};

fn ec() -> Result<Ec<NativeIo>, Error> {
    // SAFETY: the eSPI decodes of the EC's ports are the FCH's; the stage
    // and the SMI handler are the EC's only firmware clients, and both
    // run on one CPU at a time.
    Ec::discover(unsafe { NativeIo::new() })
}

/// The host events that raise the EC's SCI (lid, power button, AC,
/// battery: what the EC's AML handles) and those that wake the system from
/// S0ix.
const EVENTS: Events = Events {
    sci: crate::acpi::EC.sci_events(),
    wake: HostEvent::LidOpen.mask()
        | HostEvent::PowerButton.mask()
        | HostEvent::AcConnected.mask()
        | HostEvent::AcDisconnected.mask()
        | HostEvent::BatteryCritical.mask(),
};

/// At boot, once eSPI decodes the EC: tell it the system runs without ACPI
/// (so it marks the APU ready and applies the SoC's power limits) and
/// which events raise its SCI and wake. Then the expansion bay as the EC
/// found it, which needs no host command: an error of the first never
/// hides a dual-M.2 bay.
pub fn boot(timer: &impl Timer) -> Detected {
    let mut ec = match ec() {
        Ok(ec) => ec,
        Err(error) => {
            fstart_log::warn!(
                "lotus: EC memmap unavailable ({}); assuming empty x8 bay",
                error.description()
            );
            return Detected::Empty;
        }
    };
    if let Err(error) = ec.boot(EVENTS, timer) {
        fstart_log::warn!("lotus: EC boot init: {}", error.description());
    }
    Detected::from_ec(ec.gpu_control(), ec.module_type())
}

/// Right before the payload: POST is complete.
pub fn bios_complete(timer: &impl Timer) -> Result<(), Error> {
    ec()?.post_complete(timer)
}

/// The OS switched ACPI mode (`acpi`: on): the EC enables its SCI (and
/// resets the input modules) or goes back to non-ACPI mode. From the SMI
/// handler, which never waits out an OS command in flight.
pub fn acpi_mode(acpi: bool, delay_us: impl FnMut(u32)) -> Result<(), Error> {
    let mode = if acpi { Mode::Acpi } else { Mode::NonAcpi };
    ec()?.short_set_mode(mode, delay_us)
}
