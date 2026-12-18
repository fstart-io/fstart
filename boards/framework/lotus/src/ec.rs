// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Framework EC (NPCX, Zephyr) on eSPI: ChromeEC host commands through
//! its memory map at 0xE00. What the firmware tells it: at boot that the
//! system runs without ACPI (so it applies the SoC power limits), its SCI and
//! wake host-event masks, the end of POST before the payload, and the OS's
//! ACPI-mode switches from SMM.
use crate::bay::Detected;
use fstart_core::services::Timer;
use fstart_driver_chromeec::framework::{MEMMAP, Mode};
use fstart_driver_chromeec::{Ec, Error, EventMasks, HostEvent, LegacyMask, NativeIo};

/// Framework extended memmap offset for expansion-bay GPU/PCIe control (`0xF50`).
const GPU_CONTROL_OFFSET: u16 = 0x150;
/// Framework extended memmap offset for expansion-bay module type (`0xF57`, `BTYP`).
const GPU_TYPE_OFFSET: u16 = 0x157;
fn ec() -> Result<Ec<NativeIo>, Error> {
    // SAFETY: the eSPI decodes of the EC's ports are the FCH's; the stage
    // and the SMI handler are the EC's only firmware clients, and both
    // run on one CPU at a time.
    Ec::discover_at(unsafe { NativeIo::new() }, MEMMAP)
}

/// Host events that raise an EC SCI (lid, power button, AC, battery).
const SCI_MASK: u32 = crate::acpi::EC.sci_events() | HostEvent::PowerButton.mask();

/// Host events that wake the system from S0ix (active wake mask).
const WAKE_MASK: u32 = HostEvent::LidOpen.mask()
    | HostEvent::PowerButton.mask()
    | HostEvent::AcConnected.mask()
    | HostEvent::AcDisconnected.mask()
    | HostEvent::BatteryCritical.mask();

/// At boot, once eSPI decodes the EC: notify non-ACPI mode (so the EC marks
/// the APU ready and applies SoC power limits) and program SCI/wake masks.
fn configure(ec: &mut Ec<NativeIo>, timer: &impl Timer) -> Result<(), Error> {
    ec.framework_mode(Mode::NonAcpi, timer)?;
    let masks = EventMasks::detect(ec, timer)?;
    masks.set(ec, LegacyMask::Sci, SCI_MASK, timer)?;
    masks.set(ec, LegacyMask::Wake, WAKE_MASK, timer)
}

/// Read the expansion-bay bifurcation and dGPU presence from the EC extended
/// memory map (`0xF50`). Independent of host-command mask setup so a mask
/// error never hides a dual-M.2 bay.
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
    if let Err(error) = configure(&mut ec, timer) {
        fstart_log::warn!("lotus: EC boot init: {}", error.description());
    }
    Detected::from_gpu_control(
        ec.memmap_read8(GPU_CONTROL_OFFSET),
        ec.memmap_read8(GPU_TYPE_OFFSET),
    )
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
