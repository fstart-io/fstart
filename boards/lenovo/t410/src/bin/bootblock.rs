//! T410 bootblock: early USB power, hybrid graphics selection, DDR3
//! raminit in cache-as-RAM, and postcar loading.

#![no_std]
#![no_main]

use fstart_board_lenovo_t410::{Board, mainboard};
use fstart_core::services::NoConsole;
use fstart_log::StaticConsole;
use fstart_platform_intel::bootblock::Bootblock;

// The platform installs the debug consoles selected by `fbuild --debug`.
static CONSOLE: StaticConsole<NoConsole> = StaticConsole::new();

fstart_platform_intel::entry!(main, reset_vector);

fn main() -> ! {
    let bb = Bootblock::<Board>::enter();
    // Power USB before the optional EHCI debug console starts.
    mainboard::early_usb_power();
    let bb = bb.console(&CONSOLE, ());
    let gpio = bb.southbridge().gpio();
    // `setup_pch_gpios()` runs inside `train_memory()`, which resets GPIO49
    // to output-low. Configure GPIO21 as input and update DEVEN/GGC before
    // raminit, then power the dGPU after `setup_pch_gpios()` finishes.
    gpio.input(fstart_board_lenovo_t410::config::DGPU_DETECT_GPIO);
    let mut pins = mainboard::Pins::of(gpio);
    let mut hg = mainboard::HYBRID_GRAPHICS.board;
    let source = fstart_platform_intel::options::store();
    fstart_log::option::resolve(mainboard::HYBRID_GRAPHICS.knobs, &source, &mut hg, |_| {
        Ok(())
    });
    mainboard::early_hybrid_graphics_deven(&mut pins.dgpu_detect, hg.mode);
    let bb = bb.train_memory();
    fstart_driver_lenovo::hybrid_graphics::early_select(
        &mut pins.dgpu_detect,
        &mut pins.dgpu_power,
        fstart_board_lenovo_t410::config::DGPU_POWER_OFF_HIGH,
        hg.mode,
    );
    bb.post_dram().load_postcar()
}
