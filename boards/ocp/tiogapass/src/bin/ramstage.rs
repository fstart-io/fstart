// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tioga Pass ramstage. The platform has no silicon init yet, so this only
//! shows that a verified stage runs from the memory the FSP trained.
#![no_std]
#![no_main]
use fstart_board_ocp_tiogapass::console;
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
    fstart_log::info!("ocp-tiogapass ramstage: running from DRAM; silicon init is not implemented");
    fstart_arch::x86::boot::halt()
}
