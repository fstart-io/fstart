// SPDX-License-Identifier: MIT OR Apache-2.0
//! K11 stage: the PSP trained DRAM, copied this image and released the BSP
//! here; it trains the PCIe ports and runs to the payload.

#![no_std]
#![no_main]

use fstart_board_gmktec_k11::{self as k11, Board};
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::StaticConsole;
use fstart_platform_amd::flow::Cpu;

static CONSOLE: StaticConsole<Ns16550> = StaticConsole::new();

fstart_platform_amd::entry!(main);

fn main() -> ! {
    let stage = match fstart_platform_amd::flow::start::<Board>() {
        Cpu::Phoenix(id) => id.enter(k11::CONFIG),
        cpu => cpu.unsupported(),
    };
    stage
        .console(&CONSOLE, k11::CONSOLE)
        .init_fch()
        .train_dxio(fstart_platform_amd::phoenix::mpio::Lanes {
            slot_power: Some(k11::SLOT_POWER),
            ..fstart_platform_amd::phoenix::mpio::Lanes::new(&k11::pcie::PORTS)
        })
        .init_chipset(())
        .start_cpus()
        .scan_bus()
        .ready_to_boot()
        .emit_tables(&k11::SMBIOS)
        .boot()
}
