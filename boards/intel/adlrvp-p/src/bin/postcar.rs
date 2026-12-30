// SPDX-License-Identifier: MIT OR Apache-2.0
//! Load the Intel ADL-P RVP ramstage after leaving cache-as-RAM.
#![no_std]
#![no_main]

fstart_platform_intel::postcar_bin!(
    fstart_board_intel_adlrvp_p::Board,
    fstart_driver_uart::ns16550::Ns16550,
    fstart_board_intel_adlrvp_p::console(),
);
