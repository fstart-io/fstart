// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tioga Pass devices, processors, tables and the payload.
#![no_std]
#![no_main]
use fstart_board_ocp_tiogapass::{Board, acpi, console};
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::StaticConsole;
use fstart_platform_intel::ramstage::{Path, Ramstage};

static CONSOLE: StaticConsole<Ns16550> = StaticConsole::new();

fstart_platform_intel::entry!(main);

fn main() -> ! {
    let mut rs = Ramstage::<Board>::enter()
        .console(&CONSOLE, console())
        .memory_map()
        .start_cpus()
        .scan_bus()
        .init_chipset();
    let devices = acpi::Devices {
        tpm: rs.init_tis_tpm().family,
    };
    let rs = rs.finish_cpus().verify_boot_media().init_display();
    let rs = match rs.boot_path() {
        Path::Cold(rs) => rs.emit_tables(&acpi::SMBIOS, &devices),
        Path::Resume(rs) => rs.keep_tables(),
    };
    rs.boot()
}
