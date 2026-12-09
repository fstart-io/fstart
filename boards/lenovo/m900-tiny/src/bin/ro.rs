// SPDX-License-Identifier: MIT OR Apache-2.0
//! Lenovo ThinkCentre M900 Tiny RO stage of an RO/A/B image (`--option ab=true`).

#![no_std]
#![no_main]

fstart_platform_intel::ro_bin!(
    fstart_board_lenovo_m900_tiny::Board,
    fstart_driver_uart::ns16550::Ns16550,
    fstart_board_lenovo_m900_tiny::mainboard::console(),
    early = || {
        let _ = fstart_board_lenovo_m900_tiny::mainboard::early();
    },
);
