// SPDX-License-Identifier: MIT OR Apache-2.0
//! Z97E-ITX/ac postcar: CAR is gone; load the ramstage from DRAM.
#![no_std]
#![no_main]

fstart_platform_intel::postcar_bin!(fstart_board_asrock_z97e_itx_ac::Board);
