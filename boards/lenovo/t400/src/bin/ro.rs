// SPDX-License-Identifier: MIT OR Apache-2.0
//! Lenovo ThinkPad T400 RO stage of an RO/A/B image (`--option ab=true`).

#![no_std]
#![no_main]

fstart_platform_intel::ro_bin!(
    fstart_board_lenovo_t400::Board,
    fstart_driver_uart::ns16550::Ns16550,
    fstart_board_lenovo_t400::mainboard::console(),
    early = || {
        let _ = fstart_board_lenovo_t400::mainboard::setup_dock_console();
    },
);
