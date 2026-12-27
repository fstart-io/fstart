//! T530-family bootblock: from the reset vector in cache-as-RAM to postcar
//! in DRAM.

#![no_std]
#![no_main]

use fstart_board_lenovo_t530::{Board, config, mainboard};
use fstart_core::services::NoConsole;
use fstart_log::StaticConsole;
use fstart_platform_intel::bootblock::Bootblock;

// The platform installs the debug consoles selected by `fbuild --debug`.
static CONSOLE: StaticConsole<NoConsole> = StaticConsole::new();

fstart_platform_intel::entry!(main, reset_vector);

fn main() -> ! {
    let bb = Bootblock::<Board>::enter();
    mainboard::early_usb_power();
    let mut bb = bb.console(&CONSOLE, ());
    let mut hg = mainboard::HYBRID_GRAPHICS.board;
    let source = fstart_platform_intel::options::store();
    fstart_log::option::resolve(mainboard::HYBRID_GRAPHICS.knobs, &source, &mut hg, |_| {
        Ok(())
    });
    // `pre_raminit_init()` defers `setup_pch_gpios()` until `train_memory()`,
    // so configure DGPU_DETECT_GPIO as an input before sampling it.
    let gpio = bb.southbridge().gpio();
    gpio.input(config::DGPU_DETECT_GPIO);
    let mut pins = mainboard::Pins::of(gpio);
    // coreboot mainboard_early_init(): hybrid graphics select and EEPROM lock.
    mainboard::early_init(&mut bb.smbus(), &mut pins.dgpu_detect, hg.mode);
    bb.train_memory().post_dram().load_postcar()
}
