//! T430s / T431s bootblock: from the reset vector in cache-as-RAM to postcar
//! in DRAM.

#![no_std]
#![no_main]

use fstart_board_lenovo_t430s::{Board, mainboard};
use fstart_core::services::NoConsole;
use fstart_log::StaticConsole;
use fstart_platform_intel::bootblock::Bootblock;

// The platform installs the debug consoles selected by `fbuild --debug`.
static CONSOLE: StaticConsole<NoConsole> = StaticConsole::new();

fstart_platform_intel::entry!(main, reset_vector);

fn main() -> ! {
    let bb = Bootblock::<Board>::enter();
    // Power USB before the optional EHCI debug console probes its port.
    mainboard::early_usb_power();
    let mut bb = bb.console(&CONSOLE, ());
    // coreboot mainboard_early_init(): dGPU power and the EEPROM's RFID side.
    mainboard::early_init(&mut bb.smbus());
    bb.train_memory().post_dram().load_postcar()
}
