//! Lichee RV Dock DRAM stage: the console, the verified boot media, then
//! the payload.

#![no_std]
#![no_main]

use fstart_board_licheerv_dock as board;
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::StaticConsole;

static CONSOLE: StaticConsole<Ns16550> = StaticConsole::new();

fstart_platform_sunxi::entry!(main, handoff);

fn main(handoff: usize) -> ! {
    fstart_platform_sunxi::main_stage::<board::Board>(&CONSOLE, board::console(), handoff)
}
