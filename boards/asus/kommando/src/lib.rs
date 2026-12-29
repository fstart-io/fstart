//! Asus Kommando AST2600 BMC card support package.

#![no_std]

use fstart_driver_uart::ns16550::{AccessMode, Ns16550Config};
use fstart_platform_aspeed::facts::{AspeedBoardFacts, AspeedEmulator, AspeedSoc, BoardFacts};

/// Kommando marker.
pub struct Board;

impl AspeedBoardFacts for Board {
    const FACTS: BoardFacts = BoardFacts {
        soc: AspeedSoc::Ast2600,
        // Macronix MX66U51235F on CE0.
        flash_size: 64 * 1024 * 1024,
        emulator: Some(AspeedEmulator::Ast2600Evb),
    };
}

/// Time the boot milestones on a spare SoC timer and report them before
/// the payload jump.
pub const TIMESTAMPS: bool = false;

/// UART5, the AST2600 debug console, at 115200 baud from its clock after
/// reset, 24 MHz / 13.
pub const fn console() -> Ns16550Config {
    Ns16550Config {
        regs: AccessMode::Mmio {
            base: 0x1E78_4000,
            reg_shift: 2,
            reg_width: 4,
        },
        clock_freq: 24_000_000 / 13,
        baud_rate: 115_200,
    }
}
