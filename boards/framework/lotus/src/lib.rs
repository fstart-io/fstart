// SPDX-License-Identifier: MIT OR Apache-2.0
//! Framework Laptop 16 with an AMD Ryzen 7040 (Phoenix, FP7r2): the
//! "lotus" mainboard. The EC (Framework's Zephyr EC) sits on eSPI and owns
//! the USB-C PD controllers; the console is FCH UART0 (GPIO143/141).
//!
//! The flow is the board's: `src/bin/stage.rs`, from the PSP's reset vector
//! through link training ([`pcie`]) to the Phoenix checkpoint.
#![cfg_attr(not(test), no_std)]
/// The SMM handler, built into the separate SMM image.
#[cfg(feature = "smm")]
pub mod smm;
mod gpio;
pub mod pcie;
use fstart_driver_uart::ns16550::Ns16550Config;
use fstart_platform_amd::phoenix::{self, Config, FchConfig};

/// How the lotus wires the Phoenix blocks.
pub static CONFIG: Config = Config {
    fch: FchConfig {
        console_uart: 0,
        early_gpios: &[&gpio::GPIOS],
    },
};

/// The console on FCH UART 0.
pub const CONSOLE: Ns16550Config = phoenix::console(CONFIG.fch.console_uart);

pub struct Board;
impl fstart_platform_amd::board::Board for Board {
    const NAME: &'static str = "Framework Laptop 16 (AMD Ryzen 7040)";
    const SOCS: &'static [fstart_platform_amd::board::SocId] =
        &[fstart_platform_amd::board::SocId::Phoenix];
    /// Two CCXs of four cores, two threads each.
    const MAX_CPUS: u16 = 16;

    /// No tables yet: the flow halts at its checkpoint before them.
    fn acpi_board() -> fstart_platform_amd::acpi::Board {
        fstart_platform_amd::acpi::Board::default()
    }
}
