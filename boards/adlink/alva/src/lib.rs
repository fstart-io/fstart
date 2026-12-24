//! ADLINK Ampere Altra Developer Platform (AVA): a COM-HPC-ALT module with an
//! Altra on a carrier with an ASPEED BMC.

#![no_std]

use fstart_platform_ampere::ac01::{Ac01Board, Pl011Config, UART0_BASE, pcie::LinkSpeed};

/// Board marker.
pub struct Board;

impl Ac01Board for Board {
    const NAME: &'static str = "adlink-alva";
    const CONSOLE: Pl011Config = Pl011Config {
        base_addr: UART0_BASE,
        clock_freq: 1_843_200,
        baud_rate: 115_200,
    };
    // The numbers the vendor firmware uses, so that device names stay.
    const PCI_SEGMENTS: [u16; 8] = [0x0c, 0x0d, 0x01, 0x00, 0x02, 0x03, 0x04, 0x05];
    const PCI_MAX_GENERATION: LinkSpeed = LinkSpeed::Gen3;
}
