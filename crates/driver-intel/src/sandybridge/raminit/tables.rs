//! Frequency-indexed timing tables (coreboot `raminit_tables.c`).

use super::RefClk;

/// Frequency-dependent JEDEC timing parameters for one `(RefClk, frq)` step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FreqTimings {
    pub refi: u32,
    pub xs: u8,
    pub mod_: u8,
    pub wlo: u8,
    pub cke: u8,
    pub xpdll: u8,
    pub xp: u8,
    pub aonpd: u8,
}

macro_rules! freq_entry {
    ($refi:expr, $xs:expr, $mod_:expr, $wlo:expr, $cke:expr, $xpdll:expr, $xp:expr, $aonpd:expr) => {
        FreqTimings {
            refi: $refi,
            xs: $xs,
            mod_: $mod_,
            wlo: $wlo,
            cke: $cke,
            xpdll: $xpdll,
            xp: $xp,
            aonpd: $aonpd,
        }
    };
}

/// 133 MHz reference clock, FRQ 3..=10.
const TIMINGS_133: [FreqTimings; 8] = [
    freq_entry!(3120, 4, 12, 4, 3, 10, 3, 4),
    freq_entry!(4160, 6, 12, 5, 3, 13, 4, 5),
    freq_entry!(5200, 7, 12, 6, 4, 16, 4, 6),
    freq_entry!(6240, 8, 12, 6, 4, 20, 5, 8),
    freq_entry!(7280, 10, 15, 8, 5, 23, 6, 8),
    freq_entry!(8320, 11, 16, 8, 6, 26, 7, 10),
    freq_entry!(9360, 12, 18, 9, 6, 29, 8, 11),
    freq_entry!(10400, 14, 20, 10, 7, 32, 8, 12),
];

/// 100 MHz reference clock, FRQ 7..=12.
const TIMINGS_100: [FreqTimings; 6] = [
    freq_entry!(5460, 7, 12, 6, 4, 17, 5, 6),
    freq_entry!(6240, 8, 12, 6, 4, 20, 5, 8),
    freq_entry!(7020, 9, 14, 7, 5, 22, 6, 8),
    freq_entry!(7800, 10, 15, 8, 5, 24, 6, 9),
    freq_entry!(8580, 11, 17, 9, 6, 27, 7, 10),
    freq_entry!(9360, 12, 18, 9, 6, 32, 8, 11),
];

/// Look up frequency-dependent timings; `None` outside the supported multiplier range.
pub const fn lookup(refclk: RefClk, frq: u32) -> Option<&'static FreqTimings> {
    match refclk {
        RefClk::Mhz133 if frq >= 3 && frq <= 10 => Some(&TIMINGS_133[(frq - 3) as usize]),
        RefClk::Mhz100 if frq >= 7 && frq <= 12 => Some(&TIMINGS_100[(frq - 7) as usize]),
        _ => None,
    }
}

include!("patterns.rs");
