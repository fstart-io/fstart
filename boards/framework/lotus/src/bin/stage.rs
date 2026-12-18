// SPDX-License-Identifier: MIT OR Apache-2.0
//! Lotus stage: the PSP trained DRAM, copied this image and released the BSP
//! here; it trains the PCIe ports and runs to the payload.

#![no_std]
#![no_main]

use fstart_board_framework_lotus::{self as lotus, Board};
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::StaticConsole;
use fstart_platform_amd::flow::Cpu;

static CONSOLE: StaticConsole<Ns16550> = StaticConsole::new();

fstart_platform_amd::entry!(main);

fn main() -> ! {
    let stage = match fstart_platform_amd::flow::start::<Board>() {
        Cpu::Phoenix(id) => id.enter(lotus::CONFIG),
        cpu => cpu.unsupported(),
    };
    let stage = stage.console(&CONSOLE, lotus::CONSOLE).init_fch();
    // eSPI now decodes the EC. Use the same powered configuration for
    // MPIO and the OS, even when the module fails to assert PWROK.
    let bay = lotus::ec::boot(&stage.clock());
    let prepared = lotus::bay::prepare(&stage.hw().gpio(), bay, &stage.clock());
    let stage = stage
        .train_dxio(prepared.lanes())
        .init_chipset(())
        .start_cpus()
        .scan_bus()
        .ready_to_boot()
        .emit_tables_with(&lotus::SMBIOS, |state| {
            lotus::board_acpi(
                prepared,
                state.bridges(),
                state.physical_port(lotus::pcie::SSD_2280),
            )
        });
    if let Err(error) = lotus::ec::bios_complete(&stage.clock()) {
        fstart_log::warn!("lotus: EC BIOS complete: {}", error.description());
    }
    stage.boot()
}
