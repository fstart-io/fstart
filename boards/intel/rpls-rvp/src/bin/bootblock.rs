// SPDX-License-Identifier: MIT OR Apache-2.0
//! Intel RPL-S / HX RVP bootblock: reset through FSP memory init.
#![no_std]
#![no_main]

use fstart_board_intel_rpls_rvp::{Board, console};
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::StaticConsole;
use fstart_platform_intel::bootblock::Bootblock;

static CONSOLE: StaticConsole<Ns16550> = StaticConsole::new();

fstart_platform_intel::entry!(main, reset_vector, fsp: fstart_driver_intel::alderlake);

fn main() -> ! {
    Bootblock::<Board>::enter()
        .console(&CONSOLE, console())
        .train_memory()
        .post_dram()
        .load_postcar()
}
