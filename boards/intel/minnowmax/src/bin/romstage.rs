//! MinnowBoard MAX updatable XIP romstage for Intel RO/A/B boots: runs from
//! the RO-aliased virtual window (`0xfe40_0000`) over `RW_A` or `RW_B`,
//! trains native DDR3, and hands off the active RW slot to `postcar`.

#![no_std]
#![no_main]

use fstart_board_intel_minnowmax::{Board, mainboard};
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::StaticConsole;
use fstart_platform_intel::bootblock::Bootblock;

static CONSOLE: StaticConsole<Ns16550> = StaticConsole::new();

fstart_platform_intel::entry!(main);

fn main() -> ! {
    let mut bb = Bootblock::<Board>::enter().console(&CONSOLE, mainboard::console());
    mainboard::select_spd(bb.northbridge_mut());
    fstart_platform_intel::ab::romstage::load_postcar(bb.train_memory().post_dram())
}
