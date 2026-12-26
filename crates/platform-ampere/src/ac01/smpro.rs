// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2020 - 2023, Ampere Computing LLC. All rights reserved.

//! The doorbell mailbox of the SMpro, the management processor that owns the
//! registers the non-secure world cannot reach (the PCIe host bridges). From
//! edk2-platforms AmpereAltraPkg `MailboxInterfaceLib` and
//! `SystemFirmwareInterfaceLib`.

use fstart_core::mmio::{MmioReadOnly, MmioReadWrite, MmioWriteOnly};
use fstart_core::services::{Timer, timer::poll_until};
use tock_registers::interfaces::{Readable, Writeable};
use tock_registers::{register_bitfields, register_structs};

/// Doorbell 0 of socket 0.
const DOORBELL: usize = 0x1000_0054_0000;
/// How long EDK2 waits for an acknowledgement and for a reply.
const TIMEOUT_US: u64 = 10_000_000;

register_bitfields![u32,
    /// Doorbell message (in 0x00, out 0x10, 32 bit).
    MESSAGE [
        ADDRESS_HIGH OFFSET(0) NUMBITS(16) [],
        /// Nonzero in the reply to a read the SMpro allowed.
        STATUS OFFSET(8) NUMBITS(8) [],
        COMMAND OFFSET(24) NUMBITS(4) [
            Read = 1,
            Write = 2,
        ],
        /// 0: debug, which carries register accesses.
        TYPE OFFSET(28) NUMBITS(4) [],
    ],
    /// Doorbell status (0x20, 32 bit). Both bits are write-1-to-clear.
    STATUS [
        ACKNOWLEDGED OFFSET(0) NUMBITS(1) [],
        AVAILABLE OFFSET(16) NUMBITS(1) [],
    ],
];

register_structs! {
    Doorbell {
        (0x00 => message_in: MmioReadOnly<u32, MESSAGE::Register>),
        (0x04 => data_in: [MmioReadOnly<u32>; 2]),
        (0x0c => _reserved0),
        (0x10 => message_out: MmioWriteOnly<u32, MESSAGE::Register>),
        (0x14 => data_out: [MmioWriteOnly<u32>; 2]),
        (0x1c => _reserved1),
        (0x20 => status: MmioReadWrite<u32, STATUS::Register>),
        (0x24 => @END),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ufmt::derive::uDebug)]
pub enum Error {
    /// The SMpro did not take the message or did not answer.
    Timeout,
    /// The SMpro does not allow access to the register.
    Refused,
}

/// Register accesses through the SMpro. An error poisons the mailbox: a late
/// reply must not be taken for the answer to the next request.
pub struct Mailbox<'a> {
    doorbell: &'static Doorbell,
    timer: &'a dyn Timer,
    poisoned: bool,
}

impl<'a> Mailbox<'a> {
    /// # Safety
    ///
    /// The SoC's peripherals are mapped, and this is the only user of
    /// doorbell 0.
    pub unsafe fn new(timer: &'a dyn Timer) -> Self {
        Self {
            // SAFETY: forwarded from the caller.
            doorbell: unsafe { &*(DOORBELL as *const Doorbell) },
            timer,
            poisoned: false,
        }
    }

    pub fn read(&mut self, address: u64) -> Result<u32, Error> {
        self.send(MESSAGE::COMMAND::Read, address, 0)?;
        self.wait(STATUS::AVAILABLE::SET)?;
        let value = self.doorbell.data_in[0].get();
        let allowed = self.doorbell.message_in.read(MESSAGE::STATUS) != 0;
        self.doorbell.status.write(STATUS::AVAILABLE::SET);
        allowed.then_some(value).ok_or(Error::Refused)
    }

    pub fn write(&mut self, address: u64, value: u32) -> Result<(), Error> {
        self.send(MESSAGE::COMMAND::Write, address, value)
    }

    fn send(
        &mut self,
        command: tock_registers::fields::FieldValue<u32, MESSAGE::Register>,
        address: u64,
        value: u32,
    ) -> Result<(), Error> {
        if self.poisoned {
            return Err(Error::Timeout);
        }
        // Drop what an earlier user of the doorbell may have left.
        self.doorbell
            .status
            .write(STATUS::ACKNOWLEDGED::SET + STATUS::AVAILABLE::SET);
        self.doorbell.data_out[0].set(address as u32);
        self.doorbell.data_out[1].set(value);
        self.doorbell
            .message_out
            .write(command + MESSAGE::ADDRESS_HIGH.val((address >> 32) as u32));
        self.wait(STATUS::ACKNOWLEDGED::SET)?;
        self.doorbell.status.write(STATUS::ACKNOWLEDGED::SET);
        Ok(())
    }

    fn wait(
        &mut self,
        flag: tock_registers::fields::FieldValue<u32, STATUS::Register>,
    ) -> Result<(), Error> {
        let status = &self.doorbell.status;
        let set = poll_until(self.timer, TIMEOUT_US, || {
            status.matches_any(&[flag]).then_some(())
        });
        self.poisoned = set.is_none();
        set.ok_or(Error::Timeout)
    }
}
