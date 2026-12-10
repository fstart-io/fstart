// SPDX-License-Identifier: MIT OR Apache-2.0
//! Maximus VII Impact ramstage: Super I/O, PCI allocation, chipset, SMM, display, tables.
#![no_std]
#![no_main]

use fstart_board_asus_maximus_vii_impact::{
    Board,
    acpi::{Acpi, IDENTITY},
    superio,
};
use fstart_core::services::NoConsole;
use fstart_driver_superio::nct6791d::AfterPowerFailure;
use fstart_log::StaticConsole;
use fstart_platform_intel::{
    IntelSouthbridgeDriver,
    ramstage::{Path, Ramstage},
};

static CONSOLE: StaticConsole<NoConsole> = StaticConsole::new();
fstart_platform_intel::entry!(main);

fn main() -> ! {
    // Chipset options resolve with the console.
    let rs = Ramstage::<Board>::enter().console(&CONSOLE, ());
    // The Super I/O, not only the PCH, decides PSON# after AC loss.
    let after_power_failure = match rs.southbridge().options().power_on_after_fail {
        0 => AfterPowerFailure::Off,
        1 => AfterPowerFailure::On,
        _ => AfterPowerFailure::PreviousState,
    };
    if superio::setup(rs.is_resume(), after_power_failure).is_err() {
        rs.fail("Super I/O setup");
    }
    let rs = rs
        .memory_map()
        .scan_bus(&[])
        .init_chipset()
        .start_cpus()
        .verify_boot_media()
        .init_display();
    match rs.boot_path() {
        Path::Cold(rs) => rs.emit_tables(&IDENTITY, &Acpi),
        Path::Resume(rs) => rs.keep_tables(),
    }
    .boot()
}
