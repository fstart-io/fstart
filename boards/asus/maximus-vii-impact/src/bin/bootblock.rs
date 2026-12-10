// SPDX-License-Identifier: MIT OR Apache-2.0
//! Maximus VII Impact bootblock: reset vector, CAR, native DDR3 raminit.
#![no_std]
#![no_main]

use fstart_board_asus_maximus_vii_impact::Board;
use fstart_core::services::NoConsole;
use fstart_log::StaticConsole;
use fstart_platform_intel::bootblock::Bootblock;

static CONSOLE: StaticConsole<NoConsole> = StaticConsole::new();
fstart_platform_intel::entry!(main, reset_vector);

fn main() -> ! {
    Bootblock::<Board>::enter()
        .console(&CONSOLE, ())
        .train_memory()
        .post_dram()
        .load_postcar()
}
