// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tioga Pass ramstage, up to the PCI devices behind both sockets. The
//! processors, tables and payload are not there yet.
#![no_std]
#![no_main]
use fstart_board_ocp_tiogapass::{Board, console};
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::StaticConsole;
use fstart_platform_intel::ramstage::Ramstage;

static CONSOLE: StaticConsole<Ns16550> = StaticConsole::new();

fstart_platform_intel::entry!(main);

fn main() -> ! {
    let _rs = Ramstage::<Board>::enter()
        .console(&CONSOLE, console())
        .memory_map()
        .scan_bus();
    fstart_log::info!("ocp-tiogapass ramstage: PCI is up; processor init is not implemented");
    fstart_arch::x86::boot::halt()
}
