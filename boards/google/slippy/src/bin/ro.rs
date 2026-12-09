// SPDX-License-Identifier: MIT OR Apache-2.0
//! Google Slippy (Peppy) RO stage of an RO/A/B image (`--option ab=true`).

#![no_std]
#![no_main]

fstart_platform_intel::ro_bin!(fstart_board_google_peppy::Board);
