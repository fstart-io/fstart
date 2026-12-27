// SPDX-License-Identifier: MIT OR Apache-2.0
//! Intel RPL-S / HX RVP ramstage: FSP-S silicon init, PCI enumeration, and
//! FSP-S notify phases.
#![no_std]
#![no_main]
use fstart_board_intel_rpls_rvp::{Board, console};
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
    fstart_log::info!("intel-rpls-rvp ramstage: FSP-S and PCI scan complete");
    fstart_arch::x86::boot::halt()
}
