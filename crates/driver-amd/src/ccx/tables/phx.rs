// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Phoenix die's (Zen 4, Family 19h models 70h-7Fh) reset MSR table:
//! openSIL `CcxZen4RegisterTablesAfterApLaunch`
//! (`xUSL/CCX/Zen4/CcxResetTablesZen4.c`, 3mdeb `68ea1160`), the table
//! that ran on the Framework 16 lab unit. A record writes
//! `msr = (msr & !clear) | set`; the scopes run in order.
//!
//! The CPU guards are [`crate::ccx::phx::logical`]'s. The vendor AGESA
//! table (AmdCcxZen4Pei, the same in the FW16 4.05 and the K11 images) has
//! these records and, for Phoenix, the L3 banks' MCA_CTL_MASK bit 7
//! (C001_0407..040E) on the first thread of a complex; openSIL leaves it.
use crate::ccx::phx::logical::{ALL, CORE, CPU, ZEN4_AX};
use crate::ccx::table::{Platform, Record};
use crate::ccx::topology::Scope;

/// openSIL `AMD_PF_X2APIC`: the platform runs in x2APIC mode.
pub const X2APIC: u32 = 1 << 4;
/// openSIL `AMD_PF_APIC`: the platform runs in xAPIC mode.
pub const XAPIC: u32 = 1 << 5;

#[rustfmt::skip]
pub static RECORDS: &[Record] = &[
    // Every thread.
    Record::new(Scope::Thread, 0x1b, 0x800, 0x800),
    Record::new(Scope::Thread, 0x1b, 0x400, 0x400).platform(Platform::any(X2APIC)),
    Record::new(Scope::Thread, 0xc001_0015, 0x800_0000, 0x800_0000),
    Record::new(Scope::Thread, 0xc001_0015, 0x6000, 0x6000).cpu(CPU, ALL),
    Record::new(Scope::Thread, 0xc001_0015, 0x1_0000_0000, 0x1_0000_0000).platform(Platform::any(XAPIC)),
    Record::new(Scope::Thread, 0xc001_0400, 0x38_0000, 0x38_0000),
    Record::new(Scope::Thread, 0xc001_0401, 0x1_2800, 0x1_2800).cpu(CPU, ALL),
    Record::new(Scope::Thread, 0xc001_0402, 0x8, 0x8),
    Record::new(Scope::Thread, 0xc001_0406, 0x40, 0x40),
    Record::new(Scope::Thread, 0xc001_071c, 0x80, 0x80),
    Record::new(Scope::Thread, 0xc001_1002, 0x10, 0),
    Record::new(Scope::Thread, 0xc001_1004, 1 << 53, 0).platform(Platform::any(XAPIC)),
    Record::new(Scope::Thread, 0xc001_10dc, 0x40_0000, 0),
    Record::new(Scope::Thread, 0xc001_0140, u64::MAX, 5),
    Record::new(Scope::Thread, 0xc001_0141, u64::MAX, 0),
    // The first thread of a core.
    Record::new(Scope::Core, 0xc001_1020, 0x005c_4000_0000_0000, 0x0004_4000_0000_0000),
    Record::new(Scope::Core, 0xc001_1022, 0x8680_0000_0000_0000, 0x8680_0000_0000_0000),
    Record::new(Scope::Core, 0xc001_1028, 0x0010_0000_0000_0000, 0x0010_0000_0000_0000).core(CORE, ZEN4_AX),
    Record::new(Scope::Core, 0xc001_1028, 0x0000_0800_0000_0000, 0).cpu(CPU, ALL),
    Record::new(Scope::Core, 0xc001_102a, 0x0010_0000_0001_8080, 0x0010_0000_0001_8080),
    Record::new(Scope::Core, 0xc001_102a, 0x1_0000, 0).cpu(CPU, ALL),
    Record::new(Scope::Core, 0xc001_102e, 0x60_0000_0000, 0x40_0000_0000).cpu(CPU, ALL),
    Record::new(Scope::Core, 0xc001_10e2, 0x0002_7000_0000_0018, 0x0002_3000_0000_0018),
    Record::new(Scope::Core, 0xc001_10e5, 0x1100_0000_0400_0000, 0x1100_0000_0400_0000),
    Record::new(Scope::Core, 0xc001_10e5, 0x1800_0000_0000, 0x0800_0000_0000).cpu(CPU, ALL),
    Record::new(Scope::Core, 0xc001_10e7, 0x88, 0x80),
    // The first thread of a complex.
    Record::new(Scope::Complex, 0xc001_1093, 0xdc_1f80, 0x50_1680).cpu(CPU, ALL),
];
