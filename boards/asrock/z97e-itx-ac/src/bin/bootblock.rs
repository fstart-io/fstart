// SPDX-License-Identifier: MIT OR Apache-2.0
//! Z97E-ITX/ac bootblock: reset vector, CAR, Super I/O pins, native DDR3 raminit.
#![no_std]
#![no_main]

use fstart_board_asrock_z97e_itx_ac::{Board, superio};
use fstart_core::services::NoConsole;
use fstart_log::StaticConsole;
use fstart_platform_intel::bootblock::Bootblock;

static CONSOLE: StaticConsole<NoConsole> = StaticConsole::new();
fstart_platform_intel::entry!(main, reset_vector);

fn main() -> ! {
    // After the console, `fail` knows an S3 resume and resets.
    let bb = Bootblock::<Board>::enter().console(&CONSOLE, ());
    if superio::setup_early().is_err() {
        bb.fail("Super I/O pin setup");
    }
    bb.train_memory().post_dram().load_postcar()
}
