//! Lichee RV Dock SRAM bootblock: clocks, console, DRAM, then the DRAM stage.
#![no_std]
#![no_main]

use fstart_board_licheerv_dock as board;
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::StaticConsole;

static CONSOLE: StaticConsole<Ns16550> = StaticConsole::new();

fstart_platform_sunxi::entry!(main);

fn main() -> ! {
    fstart_platform_sunxi::bootblock::<board::Board>(&CONSOLE, board::console())
}
