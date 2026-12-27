//! T420 bootblock: from the reset vector in cache-as-RAM to postcar in DRAM.

#![no_std]
#![no_main]

use fstart_board_lenovo_t420::{Board, mainboard};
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
    // `setup_pch_gpios()` runs inside `train_memory()`; configure GPIO21 as an
    // input before reading the discrete GPU presence strap.
    bb.southbridge()
        .gpio()
        .input(fstart_board_lenovo_t420::config::DGPU_DETECT_GPIO);
    let mut pins = mainboard::Pins::of(bb.southbridge().gpio());
    let mut hg = mainboard::HYBRID_GRAPHICS.board;
    let source = fstart_platform_intel::options::store();
    fstart_log::option::resolve(mainboard::HYBRID_GRAPHICS.knobs, &source, &mut hg, |_| {
        Ok(())
    });
    // coreboot mainboard_early_init(): hybrid graphics + EEPROM RFID lock.
    mainboard::early_init(&mut pins, &mut bb.smbus(), hg.mode);
    bb.train_memory().post_dram().load_postcar()
}
