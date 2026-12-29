//! D945GCLF ramstage: chipset, devices, tables and the payload, or the OS
//! wake vector on S3 resume.

#![no_std]
#![no_main]

use fstart_board_intel_d945gclf::{Board, acpi, mainboard};
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::StaticConsole;
use fstart_platform_intel::ramstage::{Path, Ramstage};

static CONSOLE: StaticConsole<Ns16550> = StaticConsole::new();

fstart_platform_intel::entry!(main);

fn main() -> ! {
    let rs = Ramstage::<Board>::enter();
    if mainboard::setup_superio().is_err() {
        rs.fail("SuperIO setup");
    }
    let rs = rs
        .console(&CONSOLE, mainboard::console())
        .memory_map()
        .start_cpus()
        .scan_bus()
        .init_chipset()
        .finish_cpus()
        .verify_boot_media()
        .init_display();
    let rs = match rs.boot_path() {
        Path::Cold(rs) => rs.emit_tables(&acpi::D945GCLF_SMBIOS_IDENTITY, &mainboard::Acpi),
        Path::Resume(rs) => rs.keep_tables(),
    };
    // Leave the SuperIO's keyboard controller quiet before the OS probes it.
    rs.boot()
}
