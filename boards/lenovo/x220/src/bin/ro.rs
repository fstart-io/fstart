// SPDX-License-Identifier: MIT OR Apache-2.0
//! Lenovo ThinkPad X220 RO stage of an RO/A/B image (`--option ab=true`).

#![no_std]
#![no_main]

fstart_platform_intel::ro_bin!(fstart_board_lenovo_x220::Board);
