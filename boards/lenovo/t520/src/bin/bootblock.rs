//! T520 / W520 bootblock: from the reset vector in cache-as-RAM to postcar
//! in DRAM, applying the Thinker1 hybrid-graphics policy after early init.

#![no_std]
#![no_main]

use fstart_board_lenovo_t520::{Board, mainboard};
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
    let mut pins = mainboard::Pins::of(bb.southbridge().gpio());
    let mut bb = bb.console(&CONSOLE, ());
    // coreboot mainboard_early_init(): Thinker1 hybrid graphics selection and
    // AT24RF08C RFID lock. Run after `console()` so Sandy Bridge early init
    // does not re-enable IGD/GGC over a discrete-only choice.
    let mut hg = mainboard::HYBRID_GRAPHICS.board;
    let source = fstart_platform_intel::options::store();
    fstart_log::option::resolve(mainboard::HYBRID_GRAPHICS.knobs, &source, &mut hg, |_| {
        Ok(())
    });
    // `setup_pch_gpios()` runs inside `train_memory()`; switch GPIO21 from its
    // native SATA0GP reset state before reading dGPU presence.
    bb.southbridge()
        .gpio()
        .input(fstart_board_lenovo_t520::DGPU_DETECT_GPIO);
    mainboard::early_graphics(&mut pins.dgpu_detect, hg.mode);
    mainboard::early_init(&mut bb.smbus());
    bb.train_memory().post_dram().load_postcar()
}
