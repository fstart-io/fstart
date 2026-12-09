// SPDX-License-Identifier: MIT OR Apache-2.0
//! Lotus stage: the PSP trained DRAM, copied this image and released the BSP
//! here; it trains the PCIe ports and runs to the Phoenix checkpoint.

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
    stage
        .console(&CONSOLE, lotus::CONSOLE)
        .init_fch()
        // TODO: the dual-M.2 bay module (EC 0xF50[7:6] = 01 or 10) needs
        // `lotus::pcie::BAY_X4X4`, from the EC's memory map.
        .train_dxio(&lotus::pcie::BAY_X8)
        .init_chipset(())
        .start_cpus()
        .checkpoint("CPUs")
}
