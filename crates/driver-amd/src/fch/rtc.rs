// SPDX-License-Identifier: MIT OR Apache-2.0
//! The RTC and CMOS behind the I/O index/data pair at `70h/71h` of every
//! FCH.
use super::{IndexedIo, indexed_io};
use crate::window::Window;
use tock_registers::{RegisterLongName, register_bitfields};

/// CMOS bank 0 index/data.
pub const INDEX: u16 = 0x70;
/// CMOS bank 1 index/data: RAM the firmware and the ABL share.
pub const EXTENDED_INDEX: u16 = 0x72;
/// Bank 1 `0x0d`: the memory context.
pub const MEMORY_CONTEXT: u8 = 0x0d;
/// RTC register A.
pub const FREQ_SELECT: u8 = 0x0a;
/// RTC register B.
pub const CONTROL: u8 = 0x0b;
/// RTC register D.
pub const VALID: u8 = 0x0d;

register_bitfields![u8,
    /// PMx5E/5F, RTC extension index 0 (8 bits).
    pub ExtensionControl [
        ENABLE OFFSET(0) NUMBITS(1) []
    ],
    /// Register A.
    pub FreqSelect [
        /// DV0.
        BIT4 OFFSET(4) NUMBITS(1) []
    ],
    /// Register B.
    pub Control [
        DST_EN OFFSET(0) NUMBITS(1) []
    ],
    /// Register D.
    pub Valid [
        VALID OFFSET(0) NUMBITS(6) [],
        BIT6 OFFSET(6) NUMBITS(1) [],
        VRT OFFSET(7) NUMBITS(1) []
    ],
    /// Bank 1 `0x0d`: what x86 tells the ABL about the memory context it
    /// saved ([`crate::apob::restore`]; Siena V2.00 AmdPspDxeV2Rs `0x67fc`
    /// signs off, `0x684c` discards).
    pub MemoryContext [
        /// Cleared with the sign-off.
        BIT0 OFFSET(0) NUMBITS(1) [],
        /// The ABL trains: the saved context is not to be used.
        DISCARD OFFSET(1) NUMBITS(1) [],
        /// The boot on the context the flash holds completed. The ABL
        /// clears it, and without it trains.
        SIGNED_OFF OFFSET(2) NUMBITS(1) []
    ]
];

/// Bank 1 register `index` through the ports `io`.
pub fn extended<W: Window, R: RegisterLongName>(io: &W, index: u8) -> IndexedIo<'_, W, R> {
    indexed_io(io, EXTENDED_INDEX, index)
}

/// RTC/CMOS register `index` through the ports `io`.
pub fn register<W: Window, R: RegisterLongName>(io: &W, index: u8) -> IndexedIo<'_, W, R> {
    indexed_io(io, INDEX, index)
}
