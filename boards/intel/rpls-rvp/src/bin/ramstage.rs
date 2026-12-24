// SPDX-License-Identifier: MIT OR Apache-2.0
//! Intel RPL-S / HX RVP ramstage. Silicon init (FSP-S) is not wired yet, so
//! this proves a verified stage runs from FSP-trained DRAM.
#![no_std]
#![no_main]
use fstart_board_intel_rpls_rvp::console;
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::StaticConsole;

static CONSOLE: StaticConsole<Ns16550> = StaticConsole::new();

fstart_platform_intel::entry!(main);

fn main() -> ! {
    if let Ok(mut uart) = Ns16550::new(console())
        && uart.init().is_ok()
    {
        CONSOLE.install(uart);
    }
    fstart_log::info!("intel-rpls-rvp ramstage: running from DRAM; FSP-S is not implemented");
    fstart_arch::x86::boot::halt()
}
