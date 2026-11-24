//! MinnowBoard MAX immutable RO selector stage for Intel XIP RO/A/B boots.

#![no_std]
#![no_main]

use fstart_board_intel_minnowmax::{Board, mainboard};
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::StaticConsole;

static CONSOLE: StaticConsole<Ns16550> = StaticConsole::new();

fstart_platform_intel::entry!(main, reset_vector);

fn main() -> ! {
    fstart_platform_intel::ab::ro::run::<Board, _>(&CONSOLE, mainboard::console())
}
