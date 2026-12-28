//! ADLINK Ampere Altra Developer Platform (AVA): a COM-HPC-ALT module with an
//! Altra on a carrier with an ASPEED BMC.

#![no_std]

use fstart_platform_ampere::ac01::{Ac01Board, Pl011Config, UART0_BASE};

/// Board marker.
pub struct Board;

impl Ac01Board for Board {
    const NAME: &'static str = "adlink-alva";
    const CONSOLE: Pl011Config = Pl011Config {
        base_addr: UART0_BASE,
        clock_freq: 1_843_200,
        baud_rate: 115_200,
    };
}
