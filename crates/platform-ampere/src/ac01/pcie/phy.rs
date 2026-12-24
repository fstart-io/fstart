// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2020 - 2021, Ampere Computing LLC. All rights reserved.

//! The SerDes of a root complex: what `SerdesInitCalib` does in Ampere's
//! `PciePhyLib.lib` (edk2-non-osi `Silicon/Ampere/AmpereAltraBinPkg`), read
//! from its disassembly. Neither names the registers.

use fstart_core::mmio::MmioWindow;
use fstart_core::services::Timer;

pub const SIZE: u32 = 0x20_0000;
/// Reads of a status register before the library gives up.
const READS: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ufmt::derive::uDebug)]
pub enum Error {
    /// Bit 0 of 0xc104 stayed clear. The library returns 4.
    StatusC104,
    /// Bits 3:0 of 0x000c did not all get set. The library returns 3.
    Status000C,
}

/// One register the library reads, changes and writes back.
struct Step {
    offset: u32,
    clear: u32,
    set: u32,
}

const fn set(offset: u32, bits: u32) -> Step {
    Step {
        offset,
        clear: 0,
        set: bits,
    }
}

const fn clear(offset: u32, bits: u32) -> Step {
    Step {
        offset,
        clear: bits,
        set: 0,
    }
}

const BEFORE_C104: [Step; 3] = [set(0x0004, 1), set(0xc100, 1), clear(0xc10c, 1)];
const BEFORE_000C: [Step; 5] = [
    set(0x0004, 0x200),
    set(0x0004, 0x80),
    set(0x002c, 0x9),
    set(0x1_0074, 0x3003),
    clear(0xc000, 1),
];
/// Register 0x7067, in dwords, of each lane group.
const GROUPS: [Step; 4] = [
    clear(0x11_c19c, 1),
    clear(0x15_c19c, 1),
    clear(0x19_c19c, 1),
    clear(0x1d_c19c, 1),
];

/// Bring the SerDes behind `phy` out of reset.
pub fn init(phy: MmioWindow, timer: &dyn Timer) -> Result<(), Error> {
    let run = |steps: &[Step]| {
        for step in steps {
            let value = phy.read32(step.offset);
            phy.write32(step.offset, value & !step.clear | step.set);
        }
    };
    run(&BEFORE_C104);
    // The library waits after every read, also the one that succeeds.
    let ready = (0..READS).any(|_| {
        let status = phy.read32(0xc104);
        timer.delay_us(10);
        status & 1 != 0
    });
    if !ready {
        return Err(Error::StatusC104);
    }
    run(&BEFORE_000C);
    if !(0..READS).any(|_| phy.read32(0x000c) & 0xf == 0xf) {
        return Err(Error::Status000C);
    }
    for group in GROUPS {
        run(core::slice::from_ref(&group));
        let _ = phy.read32(group.offset);
    }
    Ok(())
}
