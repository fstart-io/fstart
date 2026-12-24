// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2020 - 2021, Ampere Computing LLC. All rights reserved.

//! The SerDes of a root complex: what `SerdesInitCalib` does in Ampere's
//! `PciePhyLib.lib` (edk2-non-osi `Silicon/Ampere/AmpereAltraBinPkg`), read
//! from its disassembly. Neither names the registers.

use fstart_core::mmio::{BarReg, MmioWindow};
use fstart_core::services::Timer;
use tock_registers::interfaces::{ReadWriteable, Readable};
use tock_registers::register_bitfields;

pub const SIZE: u32 = 0x20_0000;
/// Reads of a status register before the library gives up.
const READS: usize = 1000;

// Registers and bits are named by position.
register_bitfields![u32,
    /// 0x0004, 32 bit.
    REG_0004 [
        BIT0 OFFSET(0) NUMBITS(1) [],
        BIT7 OFFSET(7) NUMBITS(1) [],
        BIT9 OFFSET(9) NUMBITS(1) [],
    ],
    /// 0x000c, 32 bit.
    REG_000C [
        BITS_3_0 OFFSET(0) NUMBITS(4) [],
    ],
    /// 0x002c, 32 bit.
    REG_002C [
        BIT0 OFFSET(0) NUMBITS(1) [],
        BIT3 OFFSET(3) NUMBITS(1) [],
    ],
    /// 0xc000, 32 bit.
    REG_C000 [
        BIT0 OFFSET(0) NUMBITS(1) [],
    ],
    /// 0xc100, 32 bit.
    REG_C100 [
        BIT0 OFFSET(0) NUMBITS(1) [],
    ],
    /// 0xc104, 32 bit.
    REG_C104 [
        BIT0 OFFSET(0) NUMBITS(1) [],
    ],
    /// 0xc10c, 32 bit.
    REG_C10C [
        BIT0 OFFSET(0) NUMBITS(1) [],
    ],
    /// 0x1_0074, 32 bit.
    REG_10074 [
        BITS_1_0 OFFSET(0) NUMBITS(2) [],
        BITS_13_12 OFFSET(12) NUMBITS(2) [],
    ],
    /// Register 0x7067, in dwords, of a lane group (32 bit).
    GROUP_7067 [
        BIT0 OFFSET(0) NUMBITS(1) [],
    ],
];

const REG_0004: BarReg<u32, REG_0004::Register> = BarReg::new(0x0004);
const REG_000C: BarReg<u32, REG_000C::Register> = BarReg::new(0x000c);
const REG_002C: BarReg<u32, REG_002C::Register> = BarReg::new(0x002c);
const REG_C000: BarReg<u32, REG_C000::Register> = BarReg::new(0xc000);
const REG_C100: BarReg<u32, REG_C100::Register> = BarReg::new(0xc100);
const REG_C104: BarReg<u32, REG_C104::Register> = BarReg::new(0xc104);
const REG_C10C: BarReg<u32, REG_C10C::Register> = BarReg::new(0xc10c);
const REG_10074: BarReg<u32, REG_10074::Register> = BarReg::new(0x1_0074);
const GROUPS_7067: [BarReg<u32, GROUP_7067::Register>; 4] = [
    BarReg::new(0x11_c19c),
    BarReg::new(0x15_c19c),
    BarReg::new(0x19_c19c),
    BarReg::new(0x1d_c19c),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, ufmt::derive::uDebug)]
pub enum Error {
    /// Bit 0 of 0xc104 stayed clear. The library returns 4.
    StatusC104,
    /// Bits 3:0 of 0x000c did not all get set. The library returns 3.
    Status000C,
}

/// Bring the SerDes behind `phy` out of reset.
pub fn init(phy: MmioWindow, timer: &dyn Timer) -> Result<(), Error> {
    phy.reg(REG_0004).modify(REG_0004::BIT0::SET);
    phy.reg(REG_C100).modify(REG_C100::BIT0::SET);
    phy.reg(REG_C10C).modify(REG_C10C::BIT0::CLEAR);
    // The library waits after every read, also the one that succeeds.
    let ready = (0..READS).any(|_| {
        let ready = phy.reg(REG_C104).is_set(REG_C104::BIT0);
        timer.delay_us(10);
        ready
    });
    if !ready {
        return Err(Error::StatusC104);
    }
    phy.reg(REG_0004).modify(REG_0004::BIT9::SET);
    phy.reg(REG_0004).modify(REG_0004::BIT7::SET);
    phy.reg(REG_002C)
        .modify(REG_002C::BIT0::SET + REG_002C::BIT3::SET);
    phy.reg(REG_10074)
        .modify(REG_10074::BITS_1_0.val(3) + REG_10074::BITS_13_12.val(3));
    phy.reg(REG_C000).modify(REG_C000::BIT0::CLEAR);
    if !(0..READS).any(|_| phy.reg(REG_000C).matches_all(REG_000C::BITS_3_0.val(0xf))) {
        return Err(Error::Status000C);
    }
    for group in GROUPS_7067.map(|group| phy.reg(group)) {
        group.modify(GROUP_7067::BIT0::CLEAR);
        // The library reads it once more.
        group.get();
    }
    Ok(())
}
