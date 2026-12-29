//! MB899 ramstage: initialize devices, tables and boot the payload.

#![no_std]
#![no_main]

use fstart_board_ibase_mb899::{Board, acpi, mainboard};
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
        .scan_bus();
    if mainboard::init_hwmon().is_err() {
        rs.fail("hardware monitor");
    }
    let rs = rs
        .init_chipset()
        .finish_cpus()
        .verify_boot_media()
        .init_display();
    let rs = match rs.boot_path() {
        Path::Cold(rs) => rs.emit_tables(&acpi::MB899_SMBIOS_IDENTITY, &mainboard::Acpi),
        Path::Resume(rs) => rs.keep_tables(),
    };
    rs.boot()
}
