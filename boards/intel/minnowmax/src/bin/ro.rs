//! MinnowBoard MAX immutable RO stage for Intel XIP RO/A/B updates.

#![no_std]
#![no_main]

use fstart_board_intel_minnowmax::{Board, mainboard};
use fstart_driver_uart::ns16550::Ns16550;

fstart_platform_intel::ro_bin!(Board, Ns16550, mainboard::console());
