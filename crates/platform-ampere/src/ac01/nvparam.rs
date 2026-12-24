// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2020 - 2023, Ampere Computing LLC. All rights reserved.

//! Board settings (NVPARAM), read through TF-A's management mode (MM). From
//! edk2-platforms AmpereAltraPkg `NVParamLib` and `MmCommunicationLib`.

use super::{
    memory::MM_BUFFER,
    pcie::{RootComplex, RootKind},
};
use fstart_core::mmio::MmioReadWrite;
use tock_registers::interfaces::{Readable, Writeable};
use tock_registers::register_structs;

/// `EFI_MM_COMMUNICATE` of the SMC calling convention, 64 bit.
const MM_COMMUNICATE: u64 = 0xc400_0041;
/// e4ac5024-29be-4adc-9336-87b5a076232d
const SERVICE: [u64; 2] = [0x4adc_29be_e4ac_5024, 0x2d23_76a0_b587_3693];
const READ: u64 = 1;
const ANY_PERMISSION: u64 = 0xffff;
const SUCCESS: u64 = 0xaabb_cc00;
const NOT_SET: u64 = 0xaabb_cc01;

/// Where the board's part of NVPARAM starts, and the bytes of an entry.
const BOARD_START: u64 = 0xc000;
const ENTRY_SIZE: u64 = 8;

register_structs! {
    Message {
        (0x00 => service: [MmioReadWrite<u64>; 2]),
        (0x10 => length: MmioReadWrite<u64>),
        (0x18 => data: [MmioReadWrite<u64>; 5]),
        (0x40 => @END),
    }
}

/// Index of `NV_SI_RO_BOARD_S0_RCA0_CFG`.
const S0_RCA0_CFG: u32 = 17;

/// A group of lanes of a root complex. An RCA only has the first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneGroup {
    First = 0,
    Second = 1,
}

/// A setting of the board, by its index in the board's part of NVPARAM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoardSetting(u32);

impl BoardSetting {
    /// How `group` of the lanes of `root` is split. The settings are in this
    /// order: one for each RCA, then two for each RCB.
    pub fn lanes(root: RootComplex, group: LaneGroup) -> Self {
        let entry = match root.kind() {
            RootKind::A => root.index(),
            RootKind::B => 2 * root.index() - 4 + group as u8,
        };
        Self(S0_RCA0_CFG + u32::from(entry))
    }

    const fn id(self) -> u64 {
        BOARD_START + self.0 as u64 * ENTRY_SIZE
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ufmt::derive::uDebug)]
pub enum Error {
    /// The secure monitor refused the call, with its status.
    Monitor(i64),
    /// The service failed, with its status.
    Service(u64),
}

/// The value of `setting`, or `None` if the board does not set it.
pub fn read(setting: BoardSetting) -> Result<Option<u32>, Error> {
    // SAFETY: the buffer is mapped, and only this core, which runs no other
    // request meanwhile, uses it.
    let message = unsafe { &*(MM_BUFFER.base as *const Message) };
    for (word, value) in message.service.iter().zip(SERVICE) {
        word.set(value);
    }
    message.length.set(size_of_val(&message.data) as u64);
    for (word, value) in message
        .data
        .iter()
        .zip([READ, setting.id(), ANY_PERMISSION, 0, 0])
    {
        word.set(value);
    }
    let status: i64;
    // SAFETY: a synchronous call that only writes the buffer it is given.
    unsafe {
        core::arch::asm!(
            "dsb sy",
            "smc #0",
            "dsb sy",
            inout("x0") MM_COMMUNICATE => status,
            in("x1") 0u64,
            in("x2") MM_BUFFER.base,
            in("x3") 0u64,
            clobber_abi("C"),
        );
    }
    if status != 0 {
        return Err(Error::Monitor(status));
    }
    match message.data[0].get() {
        // A setting is 32 bits of the word.
        SUCCESS => Ok(Some(message.data[1].get() as u32)),
        NOT_SET => Ok(None),
        status => Err(Error::Service(status)),
    }
}
