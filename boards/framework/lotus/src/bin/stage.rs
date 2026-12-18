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
    // eSPI decodes the EC now; it applies the SoC power limits only after
    // this.
    if let Err(error) = lotus::ec::boot(&stage.clock()) {
        fstart_log::warn!("lotus: EC non-ACPI notify: {}", error.description());
    }
    let stage = stage
        // TODO: the dual-M.2 bay module (EC 0xF50[7:6] = 01 or 10) needs
        // `lotus::pcie::BAY_X4X4`, from the EC's memory map.
        .train_dxio(fstart_platform_amd::phoenix::mpio::Lanes {
            gpp_clocks: true,
            ..fstart_platform_amd::phoenix::mpio::Lanes::new(&lotus::pcie::BAY_X8)
        })
        .init_chipset(())
        .start_cpus()
        .scan_bus()
        .ready_to_boot()
        .emit_tables(&lotus::SMBIOS);
    if let Err(error) = lotus::ec::bios_complete(&stage.clock()) {
        fstart_log::warn!("lotus: EC BIOS complete: {}", error.description());
    }
    stage.boot()
}
