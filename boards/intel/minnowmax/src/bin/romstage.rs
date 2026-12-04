//! MinnowBoard MAX A/B `romstage`: updatable native RAM init running XIP at
//! the CAR alias window selected by RO.

#![no_std]
#![no_main]

use fstart_board_intel_minnowmax::{Board, mainboard};
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::StaticConsole;
use fstart_platform_intel::bootblock::Bootblock;

static CONSOLE: StaticConsole<Ns16550> = StaticConsole::new();

fstart_platform_intel::entry!(main, handoff);

fn main(handoff_addr: usize) -> ! {
    let mut bb = Bootblock::<Board>::enter_ab(handoff_addr).console(&CONSOLE, mainboard::console());
    mainboard::select_spd(bb.northbridge_mut());
    bb.train_memory().post_dram().load_postcar_ab()
}
