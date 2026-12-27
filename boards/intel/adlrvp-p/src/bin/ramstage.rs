// SPDX-License-Identifier: MIT OR Apache-2.0
//! Intel ADL-P RVP (DDR5) ramstage: FSP-S, PCI, MP, SMM, ACPI, SMBIOS, and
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
        .start_cpus_early()
        .scan_bus()
        .init_chipset()
        .activate_cpus()
        .verify_boot_media()
        .init_display();
    let rs = match rs.boot_path() {
        Path::Cold(rs) => rs.emit_tables(&acpi::SMBIOS, &acpi::Devices),
        Path::Resume(rs) => rs.keep_tables(),
    };
    rs.boot()
}
