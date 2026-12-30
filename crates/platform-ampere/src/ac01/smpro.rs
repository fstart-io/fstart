// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2020 - 2023, Ampere Computing LLC. All rights reserved.

//! The doorbell mailbox of the SMpro, the management processor that owns the
//! registers the non-secure world cannot reach (the PCIe host bridges). From
//! edk2-platforms AmpereAltraPkg `MailboxInterfaceLib` and
//! `SystemFirmwareInterfaceLib`.

use fstart_core::mmio::{MmioBus, RegisterArrayExt as _};
use fstart_core::services::{Timer, timer::poll_until};
use tock_registers::{Read, Write, register_bitfields, register_map};

/// Doorbell 0 of socket 0.
const DOORBELL: usize = 0x1000_0054_0000;
/// How long EDK2 waits for an acknowledgement and for a reply.
const TIMEOUT_US: u64 = 10_000_000;

register_bitfields![u32,
    /// Incoming doorbell message (0x00, 32 bit).
    MESSAGE_IN [
        /// Nonzero in the reply to a read the SMpro allowed.
        STATUS OFFSET(8) NUMBITS(8) [],
    ],
    /// Outgoing doorbell message (0x10, 32 bit).
    MESSAGE_OUT [
        ADDRESS_HIGH OFFSET(0) NUMBITS(16) [],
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

register_map! {
    #![bus(MmioBus)]
    doorbell {
        0x00 => message_in: MESSAGE_IN::Register { Read },
        0x04 => data_in: [u32; 2] { Read },
        0x0c => _,
        0x10 => message_out: MESSAGE_OUT::Register { Write },
        0x14 => data_out: [u32; 2] { Write },
        0x1c => _,
        0x20 => status: STATUS::Register { Read, Write },
    },
}

use doorbell::Interface as _;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ufmt::derive::uDebug)]
pub enum Error {
    /// The SMpro did not take the message or did not answer.
    Timeout,
    /// It did not answer an earlier request.
    Abandoned,
    /// The SMpro does not allow access to the register.
    Refused,
}

/// Register accesses through the SMpro. A timeout takes the doorbell away: a
/// late reply must not be taken for the answer to the next request.
pub struct Mailbox<'a> {
    doorbell: Option<doorbell::Real>,
    timer: &'a dyn Timer,
}

impl<'a> Mailbox<'a> {
    /// # Safety
    ///
    /// The SoC's peripherals are mapped, and this is the only user of
    /// doorbell 0.
    pub unsafe fn new(timer: &'a dyn Timer) -> Self {
        Self {
            // SAFETY: forwarded from the caller.
            doorbell: Some(unsafe { doorbell::Real::new(MmioBus::from_addr(DOORBELL)) }),
            timer,
        }
    }

    pub fn read(&mut self, address: u64) -> Result<u32, Error> {
        self.send(MESSAGE_OUT::COMMAND::Read, address, 0)?;
        let doorbell = self.wait(STATUS::AVAILABLE::SET)?;
        let value = doorbell.data_in().at(0).get();
        let allowed = doorbell.message_in().read(MESSAGE_IN::STATUS) != 0;
        doorbell.status().write(STATUS::AVAILABLE::SET);
        allowed.then_some(value).ok_or(Error::Refused)
    }

    pub fn write(&mut self, address: u64, value: u32) -> Result<(), Error> {
        self.send(MESSAGE_OUT::COMMAND::Write, address, value)
    }

    fn send(
        &mut self,
        command: tock_registers::fields::FieldValue<u32, MESSAGE_OUT::Register>,
        address: u64,
        value: u32,
    ) -> Result<(), Error> {
        let doorbell = self.doorbell.ok_or(Error::Abandoned)?;
        // Drop what an earlier user of the doorbell may have left.
        doorbell
            .status()
            .write(STATUS::ACKNOWLEDGED::SET + STATUS::AVAILABLE::SET);
        // The message holds bits 47:32, the first data word the rest.
        doorbell.data_out().at(0).set(address as u32);
        doorbell.data_out().at(1).set(value);
        doorbell
            .message_out()
            .write(command + MESSAGE_OUT::ADDRESS_HIGH.val((address >> 32) as u32));
        self.wait(STATUS::ACKNOWLEDGED::SET)?
            .status()
            .write(STATUS::ACKNOWLEDGED::SET);
        Ok(())
    }

    fn wait(
        &mut self,
        flag: tock_registers::fields::FieldValue<u32, STATUS::Register>,
    ) -> Result<doorbell::Real, Error> {
        let doorbell = self.doorbell.take().ok_or(Error::Abandoned)?;
        poll_until(self.timer, TIMEOUT_US, || {
            doorbell.status().matches_any(&[flag]).then_some(())
        })
        .ok_or(Error::Timeout)?;
        self.doorbell = Some(doorbell);
        Ok(doorbell)
    }
}
