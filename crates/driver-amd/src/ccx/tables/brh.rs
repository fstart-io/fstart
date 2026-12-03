// SPDX-License-Identifier: MIT OR Apache-2.0
//! Breithorn (Turin; Zen 5 and Zen 5c) MSR table, generated from the MSI
//! S4056 V241 BIOS dump: do not edit.
//!
//! Phase-1 (cold boot) reset tables of AGESA's `CcxProgramTablesAtReset` from
//! MSI S4056 `ES378AMS.241` `AmdCcxZen5Pei` (`0x75cf1c84` Thread,
//! `0x75cf1410` Core, `0x75cf1408` Complex), in dispatch order. Each record
//! comments its VA in the donor PE. CPU guards use the logical families from
//! `AmdSocSp5BrhPei` (`0x80000` Model 00h-0Fh Zen 5, `0x200000` Model 10h-1Fh
//! Zen 5c).

use crate::ccx::table::{Platform, Record};
use crate::ccx::topology::Scope;

/// Phase-1 (cold boot) records in dispatch order.
#[rustfmt::skip]
pub static RECORDS: &[Record] = &[
    // 75cf1a60
    Record::new(Scope::Thread, 0x1b, 0x800, 0x800),
    // 75cf1a76
    Record::new(Scope::Thread, 0x1b, 0x400, 0x400).platform(Platform::any(0x2)),
    // 75cf1a90
    Record::new(Scope::Thread, 0xc001_0015, 0x8006000, 0x8006000),
    // 75cf1aa6
    Record::new(Scope::Thread, 0xc001_0015, 0x100000000, 0x100000000).platform(Platform::any(0x4)),
    // 75cf1ac0
    Record::new(Scope::Thread, 0xc001_0400, 0x2000600, 0x2000600),
    // 75cf1ad6
    Record::new(Scope::Thread, 0xc001_0401, 0x2000, 0x2000),
    // 75cf1aec
    Record::new(Scope::Thread, 0xc001_0402, 0x8, 0x8),
    // 75cf1b02
    Record::new(Scope::Thread, 0xc001_0402, 0x8, 0x0).cpu(0x80000, 0x13d),
    // 75cf1b1e
    Record::new(Scope::Thread, 0xc001_0402, 0x8, 0x0).cpu(0x200000, 0xd),
    // 75cf1b3a
    Record::new(Scope::Thread, 0xc001_0406, 0x40, 0x40),
    // 75cf1b50
    Record::new(Scope::Thread, 0xc001_041b, 0x26, 0x26).cpu(0x100000, 0x11),
    // 75cf1b6c
    Record::new(Scope::Thread, 0xc001_041b, 0x26, 0x26).cpu(0x80000, 0x13d),
    // 75cf1b88
    Record::new(Scope::Thread, 0xc001_041b, 0x26, 0x26).cpu(0x200000, 0xd),
    // 75cf1ba4
    Record::new(Scope::Thread, 0xc001_041c, 0x2, 0x2).cpu(0x20000, 0x11),
    // 75cf1bc0
    Record::new(Scope::Thread, 0xc001_041c, 0x26, 0x26).cpu(0x40000, 0x44),
    // 75cf1bdc
    Record::new(Scope::Thread, 0xc001_041d, 0x26, 0x26).cpu(0x400000, 0x1),
    // 75cf1bf8
    Record::new(Scope::Thread, 0xc001_1004, 0x4000000000000000, 0x0).platform(Platform::any(0x8)),
    // 75cf1c12
    Record::new(Scope::Thread, 0xc001_1002, 0x40000, 0x0).platform(Platform::any(0x8)),
    // 75cf1c2c
    Record::new(Scope::Thread, 0xc001_1002, 0x200, 0x200).cpu(0x400000, 0x1),
    // 75cf1c48
    Record::new(Scope::Thread, 0xc001_1000, 0x100000, 0x100000).cpu(0x20000, 0x11),
    // 75cf1c64
    Record::new(Scope::Thread, 0xc001_1000, 0x100000, 0x100000).cpu(0x100000, 0x1),
    // 75cf0740
    Record::new(Scope::Core, 0xc000_0410, 0x8, 0x8).cpu(0x80000, 0x13d),
    // 75cf075c
    Record::new(Scope::Core, 0xc001_0010, 0x140000, 0x140000),
    // 75cf0772
    Record::new(Scope::Core, 0xc001_1020, 0x1c400000000000, 0x4400000000000),
    // 75cf0788
    Record::new(Scope::Core, 0xc001_1020, 0x4000000000000000, 0x4000000000000000).cpu(0x80000, 0x13d),
    // 75cf07a4
    Record::new(Scope::Core, 0xc001_1020, 0x4000000000000000, 0x4000000000000000).cpu(0x80000, 0xd),
    // 75cf07c0
    Record::new(Scope::Core, 0xc001_1020, 0x4000000000000000, 0x4000000000000000).cpu(0x20000, 0x11),
    // 75cf07dc
    Record::new(Scope::Core, 0xc001_1020, 0x20000000, 0x20000000).cpu(0x20000, 0x1),
    // 75cf07f8
    Record::new(Scope::Core, 0xc001_1020, 0x401c400000000000, 0x4004400000000000).cpu(0x400000, 0x1),
    // 75cf0814
    Record::new(Scope::Core, 0xc001_1020, 0x401c400000000000, 0x4004400000000000).cpu(0x40000, 0x44),
    // 75cf0830
    Record::new(Scope::Core, 0xc001_1020, 0x4000000000000000, 0x4000000000000000).cpu(0x100000, 0x11),
    // 75cf084c
    Record::new(Scope::Core, 0xc001_1020, 0x20000000, 0x20000000).cpu(0x100000, 0x1),
    // 75cf0868
    Record::new(Scope::Core, 0xc001_1021, 0x40, 0x40).cpu(0x20000, 0x11),
    // 75cf0884
    Record::new(Scope::Core, 0xc001_1021, 0x110, 0x110).cpu(0x20000, 0x1),
    // 75cf08a0
    Record::new(Scope::Core, 0xc001_1021, 0x40, 0x40).cpu(0x400000, 0x1),
    // 75cf08bc
    Record::new(Scope::Core, 0xc001_1021, 0x40, 0x40).cpu(0x100000, 0x11),
    // 75cf08d8
    Record::new(Scope::Core, 0xc001_1021, 0x110, 0x110).cpu(0x100000, 0x1),
    // 75cf08f4
    Record::new(Scope::Core, 0xc001_1021, 0x40, 0x40).cpu(0x40000, 0x44),
    // 75cf0910
    Record::new(Scope::Core, 0xc001_1023, 0x400000000000, 0x400000000000).cpu(0x80000, 0x1),
    // 75cf092c
    Record::new(Scope::Core, 0xc001_1023, 0x400000000000, 0x400000000000).cpu(0x80000, 0x4),
    // 75cf0948
    Record::new(Scope::Core, 0xc001_1023, 0x400000000000, 0x400000000000).cpu(0x200000, 0x1),
    // 75cf0964
    Record::new(Scope::Core, 0xc001_1023, 0x400000000000, 0x400000000000).cpu(0x100000, 0x1),
    // 75cf0980
    Record::new(Scope::Core, 0xc001_1023, 0x400000000000, 0x400000000000).cpu(0x20000, 0x11),
    // 75cf099c
    Record::new(Scope::Core, 0xc001_1023, 0x400000000000, 0x400000000000).cpu(0x400000, 0x1),
    // 75cf09b8
    Record::new(Scope::Core, 0xc001_1023, 0x400000000000, 0x400000000000).cpu(0x40000, 0x44),
    // 75cf09d4
    Record::new(Scope::Core, 0xc001_1028, 0x20300000000, 0x20200000000).cpu(0x20000, 0x1),
    // 75cf09f0
    Record::new(Scope::Core, 0xc001_1028, 0x300000000, 0x0).cpu(0x20000, 0x10),
    // 75cf0a0c
    Record::new(Scope::Core, 0xc001_1028, 0x20300000000, 0x20200000000).cpu(0x100000, 0x1),
    // 75cf0a28
    Record::new(Scope::Core, 0xc001_1028, 0x300000000, 0x0).cpu(0x100000, 0x10),
    // 75cf0a44
    Record::new(Scope::Core, 0xc001_102a, 0x8080, 0x8080),
    // 75cf0a5a
    Record::new(Scope::Core, 0xc001_102a, 0x10000000, 0x10000000).cpu(0x20000, 0x1),
    // 75cf0a76
    Record::new(Scope::Core, 0xc001_102a, 0x10000000, 0x10000000).cpu(0x100000, 0x1),
    // 75cf0a92
    Record::new(Scope::Core, 0xc001_102c, 0x58e10000000, 0x58c10000000).cpu(0x20000, 0x1),
    // 75cf0aae
    Record::new(Scope::Core, 0xc001_102c, 0x58e00000000, 0x58c00000000).cpu(0x20000, 0x10),
    // 75cf0aca
    Record::new(Scope::Core, 0xc001_102c, 0x58e00000000, 0x58c00000000).cpu(0x100000, 0x11),
    // 75cf0ae6
    Record::new(Scope::Core, 0xc001_102c, 0x10000000, 0x10000000).cpu(0x100000, 0x1),
    // 75cf0b02
    Record::new(Scope::Core, 0xc001_102d, 0x1800000000, 0x800000000),
    // 75cf0b18
    Record::new(Scope::Core, 0xc001_102d, 0x100000000000000, 0x100000000000000).cpu(0x80000, 0x1),
    // 75cf0b34
    Record::new(Scope::Core, 0xc001_102d, 0x100000000000000, 0x100000000000000).cpu(0x80000, 0xc),
    // 75cf0b50
    Record::new(Scope::Core, 0xc001_102d, 0x100000000000000, 0x100000000000000).cpu(0x200000, 0x1),
    // 75cf0b6c
    Record::new(Scope::Core, 0xc001_102d, 0x400000000, 0x400000000).cpu(0x80000, 0x13d),
    // 75cf0b88
    Record::new(Scope::Core, 0xc001_102d, 0x400000000, 0x400000000).cpu(0x200000, 0xd),
    // 75cf0ba4
    Record::new(Scope::Core, 0xc001_102d, 0x100000000000000, 0x100000000000000).cpu(0x20000, 0x11),
    // 75cf0bc0
    Record::new(Scope::Core, 0xc001_102d, 0x100002400000020, 0x100002400000020).cpu(0x100000, 0x11),
    // 75cf0bdc
    Record::new(Scope::Core, 0xc001_102d, 0x80000010000000, 0x10000000).cpu(0x100000, 0x1),
    // 75cf0bf8
    Record::new(Scope::Core, 0xc001_102d, 0x180002410000020, 0x100002410000020).cpu(0x20000, 0x1),
    // 75cf0c14
    Record::new(Scope::Core, 0xc001_102d, 0x100002400000020, 0x2400000020).cpu(0x20000, 0x10),
    // 75cf0c30
    Record::new(Scope::Core, 0xc001_102d, 0x100002400000020, 0x2400000020).cpu(0x400000, 0x1),
    // 75cf0c4c
    Record::new(Scope::Core, 0xc001_102d, 0x100002400000020, 0x100002400000020).cpu(0x40000, 0x44),
    // 75cf0c68
    Record::new(Scope::Core, 0xc001_102e, 0x40000020000, 0x40000020000).cpu(0x20000, 0x10),
    // 75cf0c84
    Record::new(Scope::Core, 0xc001_102e, 0x40000020000, 0x40000020000).cpu(0x100000, 0x10),
    // 75cf0ca0
    Record::new(Scope::Core, 0xc001_10e1, 0xff, 0xbf).cpu(0x100000, 0x11),
    // 75cf0cbc
    Record::new(Scope::Core, 0xc001_10e1, 0x7f00000000000000, 0x3600000000000000).cpu(0x100000, 0x1),
    // 75cf0cd8
    Record::new(Scope::Core, 0xc001_10e1, 0x7f000000000000ff, 0x36000000000000bf).cpu(0x20000, 0x1),
    // 75cf0cf4
    Record::new(Scope::Core, 0xc001_10e1, 0xff, 0xbf).cpu(0x20000, 0x10),
    // 75cf0d10
    Record::new(Scope::Core, 0xc001_10e2, 0x2700000000018, 0x2300000000018),
    // 75cf0d26
    Record::new(Scope::Core, 0xc001_10e3, 0x30fff0000000000, 0x10bae0000000000).cpu(0x20000, 0x11),
    // 75cf0d42
    Record::new(Scope::Core, 0xc001_10e3, 0x30fff0000000000, 0x10bae0000000000).cpu(0x400000, 0x1),
    // 75cf0d5e
    Record::new(Scope::Core, 0xc001_10e3, 0x30fff0000000000, 0x10bae0000000000).cpu(0x100000, 0x11),
    // 75cf0d7a
    Record::new(Scope::Core, 0xc001_10e3, 0x30fff0000000000, 0x10bae0000000000).cpu(0x40000, 0x44),
    // 75cf0d96
    Record::new(Scope::Core, 0xc001_10e4, 0x3000000000000000, 0x3000000000000000).cpu(0x20000, 0x1),
    // 75cf0db2
    Record::new(Scope::Core, 0xc001_10e4, 0x3000000000000000, 0x3000000000000000).cpu(0x100000, 0x1),
    // 75cf0dce
    Record::new(Scope::Core, 0xc001_10e5, 0x4000000, 0x4000000),
    // 75cf0de4
    Record::new(Scope::Core, 0xc001_10e5, 0x180000000000, 0x180000000000).cpu(0x100000, 0x11),
    // 75cf0e00
    Record::new(Scope::Core, 0xc001_10e5, 0x40000000, 0x40000000).cpu(0x100000, 0x1),
    // 75cf0e1c
    Record::new(Scope::Core, 0xc001_10e5, 0x180044000000, 0x180044000000).cpu(0x20000, 0x11),
    // 75cf0e38
    Record::new(Scope::Core, 0xc001_10e5, 0x2000000, 0x2000000).cpu(0x20000, 0x10),
    // 75cf0e54
    Record::new(Scope::Core, 0xc001_10e5, 0x180002000000, 0x180002000000).cpu(0x40000, 0x44),
    // 75cf0e70
    Record::new(Scope::Core, 0xc001_10e5, 0x180046000000, 0x180046000000).cpu(0x400000, 0x1),
    // 75cf0e8c
    Record::new(Scope::Core, 0xc001_10e6, 0x40, 0x40).cpu(0x80000, 0x13d),
    // 75cf0ea8
    Record::new(Scope::Core, 0xc001_10e6, 0x40, 0x40).cpu(0x80000, 0xd),
    // 75cf0ec4
    Record::new(Scope::Core, 0xc001_10e6, 0x40, 0x40).cpu(0x20000, 0x11),
    // 75cf0ee0
    Record::new(Scope::Core, 0xc001_10e6, 0x1000000, 0x1000000).cpu(0x20000, 0x10),
    // 75cf0efc
    Record::new(Scope::Core, 0xc001_10e6, 0x40, 0x40).cpu(0x400000, 0x1),
    // 75cf0f18
    Record::new(Scope::Core, 0xc001_10e6, 0x40, 0x40).cpu(0x100000, 0x11),
    // 75cf0f34
    Record::new(Scope::Core, 0xc001_10e6, 0x1000000, 0x1000000).cpu(0x100000, 0x10),
    // 75cf0f50
    Record::new(Scope::Core, 0xc001_10e6, 0x40, 0x40).cpu(0x40000, 0x44),
    // 75cf0f6c
    Record::new(Scope::Core, 0xc001_10e7, 0xc005c0001050, 0xc005c1000050).cpu(0x100000, 0x1),
    // 75cf0f88
    Record::new(Scope::Core, 0xc001_10e7, 0x30000401001050, 0x10000401001050).cpu(0x100000, 0x10),
    // 75cf0fa4
    Record::new(Scope::Core, 0xc001_10e7, 0x1c0000000, 0x1c0000000).cpu(0x80000, 0x1),
    // 75cf0fc0
    Record::new(Scope::Core, 0xc001_10e7, 0x1c0000000, 0x1c0000000).cpu(0x80000, 0xc),
    // 75cf0fdc
    Record::new(Scope::Core, 0xc001_10e7, 0xc005c3001050, 0xc005c3001050).cpu(0x20000, 0x1),
    // 75cf0ff8
    Record::new(Scope::Core, 0xc001_10e7, 0xf0000403001050, 0x10000403001050).cpu(0x20000, 0x10),
    // 75cf1014
    Record::new(Scope::Core, 0xc001_10e7, 0x800401001050, 0x800401001050).cpu(0x400000, 0x1),
    // 75cf1030
    Record::new(Scope::Core, 0xc001_10e7, 0x800401001050, 0x800401001050).cpu(0x40000, 0x44),
    // 75cf104c
    Record::new(Scope::Core, 0xc001_10e9, 0xff, 0x0).cpu(0x20000, 0x11),
    // 75cf1068
    Record::new(Scope::Core, 0xc001_10e9, 0xff, 0x0).cpu(0x400000, 0x1),
    // 75cf1084
    Record::new(Scope::Core, 0xc001_10e9, 0xff, 0x0).cpu(0x40000, 0x44),
    // 75cf10a0
    Record::new(Scope::Core, 0xc001_10e9, 0xff, 0x0).cpu(0x80000, 0xc),
    // 75cf10bc
    Record::new(Scope::Core, 0xc001_10e9, 0xff, 0x0).cpu(0x80000, 0x30),
    // 75cf10d8
    Record::new(Scope::Core, 0xc001_10e9, 0xff, 0x0).cpu(0x200000, 0xd),
    // 75cf10f4
    Record::new(Scope::Core, 0xc001_10e9, 0xff, 0x0).cpu(0x100000, 0x11),
    // 75cf1110
    Record::new(Scope::Core, 0xc001_10ea, 0xff, 0x32).cpu(0x20000, 0x11),
    // 75cf112c
    Record::new(Scope::Core, 0xc001_10ea, 0xff, 0x32).cpu(0x400000, 0x1),
    // 75cf1148
    Record::new(Scope::Core, 0xc001_10ea, 0xff, 0x32).cpu(0x40000, 0x44),
    // 75cf1164
    Record::new(Scope::Core, 0xc001_10ea, 0xff, 0x32).cpu(0x80000, 0xc),
    // 75cf1180
    Record::new(Scope::Core, 0xc001_10ea, 0xff, 0x32).cpu(0x80000, 0x30),
    // 75cf119c
    Record::new(Scope::Core, 0xc001_10ea, 0xff, 0x32).cpu(0x200000, 0xd),
    // 75cf11b8
    Record::new(Scope::Core, 0xc001_10ea, 0xff, 0x32).cpu(0x100000, 0x11),
    // 75cf11d4
    Record::new(Scope::Core, 0xc001_10eb, 0x50000c, 0x50000c).cpu(0x20000, 0x1),
    // 75cf11f0
    Record::new(Scope::Core, 0xc001_10eb, 0xffff000000000004, 0x80000000000004).cpu(0x20000, 0x10),
    // 75cf120c
    Record::new(Scope::Core, 0xc001_10eb, 0x40000, 0x40000).cpu(0x80000, 0x1),
    // 75cf1228
    Record::new(Scope::Core, 0xc001_10eb, 0x40000, 0x40000).cpu(0x80000, 0x4),
    // 75cf1244
    Record::new(Scope::Core, 0xc001_10eb, 0x50000c, 0x50000c).cpu(0x100000, 0x1),
    // 75cf1260
    Record::new(Scope::Core, 0xc001_10eb, 0xffff000000000004, 0x80000000000004).cpu(0x100000, 0x10),
    // 75cf127c
    Record::new(Scope::Core, 0xc001_10eb, 0xffff000000000004, 0x80000000000004).cpu(0x400000, 0x1),
    // 75cf1298
    Record::new(Scope::Core, 0xc001_10eb, 0x8, 0x8).cpu(0x40000, 0x44),
    // 75cf12b4
    Record::new(Scope::Core, 0xc001_10ec, 0x3e0, 0x3e0).cpu(0x20000, 0x11),
    // 75cf12d0
    Record::new(Scope::Core, 0xc001_10ec, 0x3e0, 0x3e0).cpu(0x100000, 0x10),
    // 75cf12ec
    Record::new(Scope::Core, 0xc001_10ec, 0x3e0, 0x3e0).cpu(0x80000, 0x30),
    // 75cf1308
    Record::new(Scope::Core, 0xc001_10ec, 0x3e0, 0x3e0).cpu(0x200000, 0xd),
    // 75cf1324
    Record::new(Scope::Core, 0xc001_10ec, 0x3e0, 0x3e0).cpu(0x400000, 0x1),
    // 75cf1340
    Record::new(Scope::Core, 0xc001_10ec, 0x3e0, 0x3e0).cpu(0x40000, 0x44),
    // 75cf135c
    Record::new(Scope::Core, 0xc001_10ed, 0xfffffffe00000020, 0x200000000).cpu(0x20000, 0x11),
    // 75cf1378
    Record::new(Scope::Core, 0xc001_10ed, 0x2000, 0x2000).cpu(0x20000, 0x1),
    // 75cf1394
    Record::new(Scope::Core, 0xc001_10ed, 0xfffffffe00000020, 0x200000000).cpu(0x400000, 0x1),
    // 75cf13b0
    Record::new(Scope::Core, 0xc001_10ed, 0xfffffffe00000020, 0x200000000).cpu(0x100000, 0x11),
    // 75cf13cc
    Record::new(Scope::Core, 0xc001_10ed, 0x2000, 0x2000).cpu(0x100000, 0x1),
    // 75cf13e8
    Record::new(Scope::Core, 0xc001_10ed, 0xfffffffe00000020, 0x200000000).cpu(0x40000, 0x44),
    // 75cf1438
    Record::new(Scope::Complex, 0xc000_2074, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf1454
    Record::new(Scope::Complex, 0xc000_2084, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf1470
    Record::new(Scope::Complex, 0xc000_2094, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf148c
    Record::new(Scope::Complex, 0xc000_20a4, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf14a8
    Record::new(Scope::Complex, 0xc000_20b4, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf14c4
    Record::new(Scope::Complex, 0xc000_20c4, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf14e0
    Record::new(Scope::Complex, 0xc000_20d4, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf14fc
    Record::new(Scope::Complex, 0xc000_20e4, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf1518
    Record::new(Scope::Complex, 0xc000_20f4, 0x18300000200, 0x100000000).cpu(0x400000, 0x1),
    // 75cf1534
    Record::new(Scope::Complex, 0xc000_2104, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf1550
    Record::new(Scope::Complex, 0xc000_2114, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf156c
    Record::new(Scope::Complex, 0xc000_2124, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf1588
    Record::new(Scope::Complex, 0xc000_2134, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf15a4
    Record::new(Scope::Complex, 0xc000_2144, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf15c0
    Record::new(Scope::Complex, 0xc000_2154, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf15dc
    Record::new(Scope::Complex, 0xc000_2164, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf15f8
    Record::new(Scope::Complex, 0xc000_2174, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf1614
    Record::new(Scope::Complex, 0xc000_2184, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf1630
    Record::new(Scope::Complex, 0xc000_2194, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf164c
    Record::new(Scope::Complex, 0xc000_21a4, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf1668
    Record::new(Scope::Complex, 0xc000_21b4, 0x18700000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf1684
    Record::new(Scope::Complex, 0xc000_21d4, 0x18500000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf16a0
    Record::new(Scope::Complex, 0xc000_21e4, 0x18500000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf16bc
    Record::new(Scope::Complex, 0xc000_21f4, 0x18500000200, 0x500000000).cpu(0x400000, 0x1),
    // 75cf16d8
    Record::new(Scope::Complex, 0xc001_0407, 0x80, 0x80).cpu(0x400000, 0x1),
    // 75cf16f4
    Record::new(Scope::Complex, 0xc001_0408, 0x80, 0x80).cpu(0x400000, 0x1),
    // 75cf1710
    Record::new(Scope::Complex, 0xc001_0409, 0x80, 0x80).cpu(0x400000, 0x1),
    // 75cf172c
    Record::new(Scope::Complex, 0xc001_040a, 0x80, 0x80).cpu(0x400000, 0x1),
    // 75cf1748
    Record::new(Scope::Complex, 0xc001_040b, 0x80, 0x80).cpu(0x400000, 0x1),
    // 75cf1764
    Record::new(Scope::Complex, 0xc001_040c, 0x80, 0x80).cpu(0x400000, 0x1),
    // 75cf1780
    Record::new(Scope::Complex, 0xc001_040d, 0x80, 0x80).cpu(0x400000, 0x1),
    // 75cf179c
    Record::new(Scope::Complex, 0xc001_040e, 0x80, 0x80).cpu(0x400000, 0x1),
    // 75cf17b8
    Record::new(Scope::Complex, 0xc001_0407, 0x80, 0x80).cpu(0x20000, 0x11),
    // 75cf17d4
    Record::new(Scope::Complex, 0xc001_0408, 0x80, 0x80).cpu(0x20000, 0x11),
    // 75cf17f0
    Record::new(Scope::Complex, 0xc001_0409, 0x80, 0x80).cpu(0x20000, 0x11),
    // 75cf180c
    Record::new(Scope::Complex, 0xc001_040a, 0x80, 0x80).cpu(0x20000, 0x11),
    // 75cf1828
    Record::new(Scope::Complex, 0xc001_040b, 0x80, 0x80).cpu(0x20000, 0x11),
    // 75cf1844
    Record::new(Scope::Complex, 0xc001_040c, 0x80, 0x80).cpu(0x20000, 0x11),
    // 75cf1860
    Record::new(Scope::Complex, 0xc001_040d, 0x80, 0x80).cpu(0x20000, 0x11),
    // 75cf187c
    Record::new(Scope::Complex, 0xc001_040e, 0x80, 0x80).cpu(0x20000, 0x11),
    // 75cf1898
    Record::new(Scope::Complex, 0xc001_0407, 0x80, 0x80).cpu(0x100000, 0x11),
    // 75cf18b4
    Record::new(Scope::Complex, 0xc001_0408, 0x80, 0x80).cpu(0x100000, 0x11),
    // 75cf18d0
    Record::new(Scope::Complex, 0xc001_0409, 0x80, 0x80).cpu(0x100000, 0x11),
    // 75cf18ec
    Record::new(Scope::Complex, 0xc001_040a, 0x80, 0x80).cpu(0x100000, 0x11),
    // 75cf1908
    Record::new(Scope::Complex, 0xc001_040b, 0x80, 0x80).cpu(0x100000, 0x11),
    // 75cf1924
    Record::new(Scope::Complex, 0xc001_040c, 0x80, 0x80).cpu(0x100000, 0x11),
    // 75cf1940
    Record::new(Scope::Complex, 0xc001_040d, 0x80, 0x80).cpu(0x100000, 0x11),
    // 75cf195c
    Record::new(Scope::Complex, 0xc001_040e, 0x80, 0x80).cpu(0x100000, 0x11),
    // 75cf1978
    Record::new(Scope::Complex, 0xc001_0407, 0x80, 0x80).cpu(0x40000, 0x44),
    // 75cf1994
    Record::new(Scope::Complex, 0xc001_0408, 0x80, 0x80).cpu(0x40000, 0x44),
    // 75cf19b0
    Record::new(Scope::Complex, 0xc001_0409, 0x80, 0x80).cpu(0x40000, 0x44),
    // 75cf19cc
    Record::new(Scope::Complex, 0xc001_040a, 0x80, 0x80).cpu(0x40000, 0x44),
    // 75cf19e8
    Record::new(Scope::Complex, 0xc001_040b, 0x80, 0x80).cpu(0x40000, 0x44),
    // 75cf1a04
    Record::new(Scope::Complex, 0xc001_040c, 0x80, 0x80).cpu(0x40000, 0x44),
    // 75cf1a20
    Record::new(Scope::Complex, 0xc001_040d, 0x80, 0x80).cpu(0x40000, 0x44),
    // 75cf1a3c
    Record::new(Scope::Complex, 0xc001_040e, 0x80, 0x80).cpu(0x40000, 0x44),
];
