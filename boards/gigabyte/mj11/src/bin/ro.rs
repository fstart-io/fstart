// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Gigabyte MJ11-EC1 immutable RO selector stage (PSP BIOS directory entry `0x62`).
//!
//! Runs with SPI100 burst prefetch + WP MTRR caching, verifies the active RW
//! slot (Ed25519 + SHA-256), decompresses RW `stage` into
//! `0x76c8_0000..0x76f8_0000`, and jumps to it.

#![no_std]
#![no_main]

use fstart_board_gigabyte_mj11::{Board, bmc};

fstart_platform_amd::entry!(main);

fn main() -> ! {
    fstart_platform_amd::ab::ro::run_zeppelin_ro::<Board>(|fch| bmc::early_init(fch), bmc::CONSOLE)
}
