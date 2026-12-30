// SPDX-License-Identifier: MIT OR Apache-2.0
//! Intel ADL-P DDR5 RVP ramstage: MP/SMM, FSP-S, PCI, ACPI, SMBIOS, and
//! payload handoff.
#![no_std]
#![no_main]
use fstart_board_intel_adlrvp_p::{Board, acpi, console};
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::StaticConsole;
use fstart_platform_intel::ramstage::{Path, Ramstage};

static CONSOLE: StaticConsole<Ns16550> = StaticConsole::new();

fstart_platform_intel::entry!(main);

fn main() -> ! {
    let rs = Ramstage::<Board>::enter()
        .console(&CONSOLE, console())
        .memory_map()
        .start_cpus()
        .scan_bus()
        .init_chipset()
        .finish_cpus()
        .init_display();
    let rs = match rs.boot_path() {
        Path::Cold(rs) => rs.emit_tables(&acpi::SMBIOS, &acpi::Devices),
        Path::Resume(rs) => rs.keep_tables(),
    };
    rs.boot()
}
