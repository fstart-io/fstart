//! SPI flash CPU windows: 16 MiB ROM2 (`[FF00_0000h, 1_0000_0000h)`) and 64 MiB ROM3 (`[FD_0000_0000h, FD_0400_0000h)`).

/// ROM3 window base (PPR 55570 §9.1.13).
pub const BASE: u64 = 0xFD_0000_0000;
