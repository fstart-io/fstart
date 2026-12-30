// SPDX-License-Identifier: MIT OR Apache-2.0
//! RS/Brh PSP ACPI EINJ service (MP0_C2PMSG_31, RasEinj C2P 41h).

use core::ops::Range;
use fstart_core::mmio::{MmioBus, MmioReadWrite, RegisterArrayExt as _};
use fstart_core::services::timer::Timer;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};
use tock_registers::{
    LocalRegisterCopy, Read, Span as _, Write, array::Len as _, register_bitfields, register_map,
};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

use super::Variant;
use super::command::Command;

register_bitfields![u32,
    /// `MP0_C2PMSG_31`, the RAS mailbox.
    pub RAS_MBOX [
        DATA OFFSET(0) NUMBITS(16) [],
        COMMAND OFFSET(16) NUMBITS(8) [],
        /// The request's result, with `DONE`.
        STATUS OFFSET(24) NUMBITS(4) [],
        /// Kept across requests.
        PRESERVED OFFSET(28) NUMBITS(3) [],
        /// The PSP finished the request; written 0 with each request.
        DONE OFFSET(31) NUMBITS(1) []
    ],
    /// GET_ERROR_TYPE's answer: ACPI EINJ error-type bits.
    pub ERROR_TYPES [
        /// The vendor-defined types of [`VendorExtension`] are supported.
        VENDOR OFFSET(31) NUMBITS(1) []
    ],
    /// The command word BEGIN_OPERATION and the status actions use.
    pub COMMAND [
        BUSY OFFSET(0) NUMBITS(1) [],
        STATUS OFFSET(1) NUMBITS(31) []
    ],
    /// ACPI's PCIe SBDF encoding (vendor error type extension).
    pub SBDF [
        FUNCTION OFFSET(8) NUMBITS(3) [],
        DEVICE OFFSET(11) NUMBITS(5) [],
        BUS OFFSET(16) NUMBITS(8) [],
        SEGMENT OFFSET(24) NUMBITS(8) []
    ]
];

/// `MP0_C2PMSG_31` in the PSP BAR (PSP_BASE + `1057Ch`, `ApeiEinjInstall`).
pub const MAILBOX_OFFSET: u64 = 0x1_057c;
/// Brh's `MP0_C2PMSG_31`, in the PSP BAR's second C2P block (S4056 V241
/// Turin `AmdPlatformRasBrhDxe` `ApeiEinjInstall` `9cb0`: PSP_BASE +
/// `1097Ch`). The protocol, buffer and EXECUTE value are RS's.
pub const MAILBOX_OFFSET_BRH: u64 = 0x1_097c;
/// EXECUTE_OPERATION's write: command 4, data 83h (the vendor template).
pub const EXECUTE: u32 = 0x0004_0083;
/// Commands 0..=3 return bits `16n..16n+16` of the buffer's address.
const ADDRESS_WORDS: u8 = 4;
const TIMEOUT_US: u64 = 100_000;
const POLL_US: u64 = 10;

register_map! {
    #![bus(MmioBus)]
    /// The command buffer as the vendor's EINJ table addresses it, in DRAM
    /// (the ABL's `ReservedRasEinj` hole).
    pub buffer {
        /// GET_ERROR_TYPE.
        0x000 => error_types: ERROR_TYPES::Register { Read },
        0x004 => _,
        /// SET_ERROR_TYPE.
        0x008 => error_type: u32 { Read, Write },
        0x00c => _,
        /// BEGIN writes 1; CHECK_BUSY_STATUS and GET_COMMAND_STATUS read it.
        0x010 => command: COMMAND::Register { Read, Write },
        0x014 => _,
        /// GET_TRIGGER_ACTION_TABLE: the trigger table's address.
        0x020 => trigger_pointer: u64 { Read, Write },
        /// The trigger action writes 1 here.
        0x028 => trigger_doorbell: u32 { Read, Write },
        /// END_OPERATION writes 1.
        0x02c => end: u32 { Read, Write },
        /// SET_ERROR_TYPE_WITH_ADDRESS: the OS's parameter block.
        0x030 => parameters: parameters,
        /// The vendor-type extension, right after the parameters.
        0x054 => vendor_extension: vendor_extension,
        0x080 => trigger_table: [u8; 0x80] { Read, Write },
        /// GET_EXECUTE_OPERATION_TIMINGS.
        0x100 => timings: u64 { Read },
    },

    /// ACPI's SET_ERROR_TYPE_WITH_ADDRESS data structure. Its 64-bit fields
    /// are dword pairs: the structure, as placed, is only dword aligned.
    pub parameters {
        0x00 => error_type: u32 { Read, Write },
        /// From this structure's start; 0 without a vendor extension.
        0x04 => vendor_extension_offset: u32 { Read, Write },
        0x08 => flags: u32 { Read, Write },
        0x0c => processor: u32 { Read, Write },
        0x10 => memory_address: [u32; 2] { Read, Write },
        0x18 => memory_mask: [u32; 2] { Read, Write },
        0x20 => pcie_sbdf: SBDF::Register { Read, Write },
    },

    /// ACPI's vendor error type extension structure, as the vendor fills it.
    pub vendor_extension {
        0x00 => length: u32 { Read, Write },
        0x04 => sbdf: SBDF::Register { Read, Write },
        /// Vendor ID (low half) and device ID, as config dword 0 reads.
        0x08 => id: u32 { Read, Write },
        /// Revision ID; the rest is reserved.
        0x0c => revision: u32 { Read, Write },
        /// OEM qword the PSP owns; firmware leaves it alone.
        0x10 => psp: [u32; 2] { Read, Write },
        0x18 => oem: [u32; 5] { Read, Write },
    },
}

use buffer::Interface as _;
use parameters::Interface as _;
use vendor_extension::Interface as _;

const BUFFER_ALIGN: u64 = align_of::<u64>() as u64;
const TRIGGER_TABLE_LEN: usize = buffer::lengths::trigger_table::LEN;

/// Lay the buffer at `base` out as `ApeiEinjInstall` leaves it: no command
/// pending, `trigger` (the trigger action table) in place and pointed
/// to, the parameters cleared. Returns the supported types.
///
/// # Safety
/// `base` is the PSP's EINJ command buffer (see [`Mailbox::buffer`]),
/// identity mapped, and the caller is its only user until the OS runs.
pub unsafe fn prepare(
    base: u64,
    trigger: &[u8],
) -> Result<LocalRegisterCopy<u32, ERROR_TYPES::Register>, Error> {
    if trigger.len() > TRIGGER_TABLE_LEN {
        return Err(Error::TriggerTable(trigger.len()));
    }
    // SAFETY: the caller's contract; `Mailbox::buffer` checked its
    // alignment and that all of it is in the hole.
    let buf = unsafe { buffer::Real::new(MmioBus::from_addr(base as usize)) };
    buf.command().set(0);
    for (i, byte) in trigger.iter().enumerate() {
        buf.trigger_table().at(i).set(*byte);
    }
    buf.trigger_pointer()
        .set(base + <MmioBus as buffer::Bus>::trigger_table_offset as u64);
    let p = buf.parameters();
    p.error_type().set(0);
    p.vendor_extension_offset().set(0);
    p.flags().set(0);
    p.processor().set(0);
    for i in 0..2 {
        p.memory_address().at(i).set(0);
    }
    for i in 0..2 {
        p.memory_mask().at(i).set(0);
    }
    p.pcie_sbdf().set(0);
    Ok(buf.error_types().extract())
}

/// Name the device vendor-defined types inject into: segment and bus 0,
/// `device`.`function` with config dword 0 `id` (the vendor names DF F0,
/// 00:18.0). Points the parameters at the extension; the PSP's OEM
/// qword stays.
pub fn describe_vendor_device(buf: buffer::Real, device: u8, function: u8, id: u32) {
    let e = buf.vendor_extension();
    e.length()
        .set(vendor_extension::Real::<MmioBus>::SIZE as u32);
    e.sbdf()
        .write(SBDF::DEVICE.val(device.into()) + SBDF::FUNCTION.val(function.into()));
    e.id().set(id);
    e.revision().set(0);
    for i in 0..5 {
        e.oem().at(i).set(0);
    }
    buf.parameters()
        .vendor_extension_offset()
        .set(parameters::Real::<MmioBus>::SIZE as u32);
}

/// RasEinj (C2P 41h), sent from SMM with the SMM flag: action 1 opens the
/// PSP's EINJ service. AmdPlatformRasRsSmm `RasEnablePspEinj` (S4056 V241
/// Genoa `AmdPlatformRasRsSmm...pe.c:7945-7980`: size 0Ch, action 1, the
/// flag set around it). Milan's AmdPlatformRasGnSmm takes 41h actions too
/// (sp3 `decomp/milan-s8030-v404/AmdPlatformRasGnSmm...pe.c:6084`); Rome's
/// RAS commands are 22h ([`super::ras`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
pub struct RasEinj {
    pub action: u32,
}

impl RasEinj {
    pub const ENABLE: Self = Self { action: 1 };
}

impl Command for RasEinj {
    const ID: u8 = 0x41;
    const NAME: &'static str = "RasEinj";
    fn supported(generation: Variant) -> bool {
        generation == Variant::Gn
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The register reads all-ones: no PSP BAR, or the service is closed.
    Unavailable,
    Timeout {
        command: u8,
    },
    Status {
        command: u8,
        status: u8,
    },
    /// The buffer isn't where the ABL reserved it.
    Placement(u64),
    /// A trigger action table that does not fit the buffer's slot.
    TriggerTable(usize),
}

pub struct Mailbox<R> {
    register: R,
}

impl Mailbox<&'static MmioReadWrite<u32, RAS_MBOX::Register>> {
    /// The RAS mailbox of the PSP whose BAR is mapped at `bar`, at
    /// [`MAILBOX_OFFSET`].
    ///
    /// # Safety
    /// `bar` is an enabled PSP BAR, identity mapped and uncached, and the
    /// caller is the only user of the RAS mailbox.
    pub unsafe fn mmio(bar: u64) -> Self {
        // SAFETY: forwarded.
        unsafe { Self::mmio_at(bar, MAILBOX_OFFSET) }
    }

    /// The RAS mailbox at `bar + offset` ([`MAILBOX_OFFSET`],
    /// [`MAILBOX_OFFSET_BRH`]).
    ///
    /// # Safety
    /// As [`Self::mmio`]; `offset` is the die's `MP0_C2PMSG_31`.
    pub unsafe fn mmio_at(bar: u64, offset: u64) -> Self {
        // SAFETY: the caller's contract; a dword-aligned MMIO register.
        Self::new(unsafe { &*((bar + offset) as *const MmioReadWrite<u32, _>) })
    }
}

impl<R> Mailbox<R>
where
    R: core::ops::Deref,
    R::Target: Sized
        + Readable<T = u32, R = RAS_MBOX::Register>
        + Writeable<T = u32, R = RAS_MBOX::Register>,
{
    pub const fn new(register: R) -> Self {
        Self { register }
    }

    /// One request: `command` and `data`, then wait for `DONE`
    /// (`ExecutePspRasEinjCmd`). Returns the reply's data; a non-zero
    /// status is an error.
    pub fn request(&self, timer: &impl Timer, command: u8, data: u16) -> Result<u16, Error> {
        let register = &*self.register;
        if register.get() == u32::MAX {
            return Err(Error::Unavailable);
        }
        register.modify(
            RAS_MBOX::DONE::CLEAR
                + RAS_MBOX::STATUS.val(0)
                + RAS_MBOX::COMMAND.val(command.into())
                + RAS_MBOX::DATA.val(data.into()),
        );
        let mut waited = 0;
        while !register.is_set(RAS_MBOX::DONE) {
            if waited >= TIMEOUT_US {
                return Err(Error::Timeout { command });
            }
            timer.delay_us(POLL_US);
            waited += POLL_US;
        }
        let reply = register.extract();
        match reply.read(RAS_MBOX::STATUS) as u8 {
            0 => Ok(reply.read(RAS_MBOX::DATA) as u16),
            status => Err(Error::Status { command, status }),
        }
    }

    /// The command buffer, which must be in the ABL's `ReservedRasEinj`
    /// hole, all of it, and aligned as a [`buffer`] ([`prepare`]).
    pub fn buffer(&self, timer: &impl Timer, reserved: &Range<u64>) -> Result<u64, Error> {
        let mut address = 0;
        for word in 0..ADDRESS_WORDS {
            address |= u64::from(self.request(timer, word, 0)?) << (16 * word);
        }
        if address < reserved.start
            || !address.is_multiple_of(BUFFER_ALIGN)
            || address
                .checked_add(buffer::Real::<MmioBus>::SIZE as u64)
                .is_none_or(|end| end > reserved.end)
        {
            return Err(Error::Placement(address));
        }
        Ok(address)
    }
}

/// The EINJ table's actions over the command buffer at `buffer` and the RAS
/// mailbox at `mailbox` (the vendor template, `AdjustInjectionInstEntries`).
#[cfg(feature = "acpi")]
pub fn entries(mailbox: u64, buffer: u64) -> [fstart_acpi::einj::Entry; 10] {
    use buffer::Bus as _;
    use fstart_acpi::einj::{Action, Entry, Instruction, Register};
    use fstart_acpi::gas::AccessSize;
    let word = |offset: usize| Register::memory(buffer + offset as u64, 32);
    let qword = |offset: usize| Register::memory(buffer + offset as u64, 64);
    [
        Entry::new(
            Action::BeginOperation,
            Instruction::WriteRegisterValue,
            word(MmioBus::command_offset),
            1,
            0xffff_ffff,
        ),
        Entry::new(
            Action::GetTriggerActionTable,
            Instruction::ReadRegister,
            qword(MmioBus::trigger_pointer_offset),
            0,
            u64::MAX,
        ),
        Entry::new(
            Action::SetErrorType,
            Instruction::WriteRegister,
            word(MmioBus::error_type_offset),
            0,
            0xffff_ffff,
        ),
        Entry::new(
            Action::GetErrorType,
            Instruction::ReadRegister,
            word(MmioBus::error_types_offset),
            0,
            0xffff_ffff,
        ),
        Entry::new(
            Action::EndOperation,
            Instruction::WriteRegisterValue,
            word(MmioBus::end_offset),
            1,
            0xffff_ffff,
        ),
        Entry::new(
            Action::ExecuteOperation,
            Instruction::WriteRegisterValue,
            Register::memory(mailbox, 32),
            EXECUTE.into(),
            0xffff_ffff,
        ),
        Entry::new(
            Action::CheckBusyStatus,
            Instruction::ReadRegisterValue,
            word(MmioBus::command_offset),
            1,
            1,
        ),
        Entry::new(
            Action::GetCommandStatus,
            Instruction::ReadRegister,
            word(MmioBus::command_offset).field(COMMAND::STATUS.shift as u8, 31),
            0,
            0xffff_ffff,
        )
        .with_access(AccessSize::DwordAccess),
        // Linux writes its parameter block at this register's address.
        Entry::new(
            Action::SetErrorTypeWithAddress,
            Instruction::WriteRegister,
            qword(MmioBus::parameters_offset),
            0,
            u64::MAX,
        ),
        Entry::new(
            Action::GetExecuteOperationTimings,
            Instruction::ReadRegister,
            qword(MmioBus::timings_offset),
            0,
            u64::MAX,
        ),
    ]
}

/// The trigger action table's one entry, which firmware writes at
/// `buffer::trigger_table`: a doorbell write of 1 (the vendor template).
#[cfg(feature = "acpi")]
pub fn trigger(buffer: u64) -> fstart_acpi::einj::Entry {
    use fstart_acpi::einj::{Action, Entry, Instruction, Register};
    Entry::new(
        Action::TriggerError,
        Instruction::WriteRegisterValue,
        Register::memory(
            buffer + <MmioBus as buffer::Bus>::trigger_doorbell_offset as u64,
            32,
        ),
        1,
        0xffff_ffff,
    )
    .preserve()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    struct Clock;
    impl Timer for Clock {
        fn delay_us(&self, _: u64) {}
        fn timestamp_us(&self) -> u64 {
            0
        }
    }

    struct Psp {
        value: Cell<u32>,
        address: u64,
        status: u32,
    }
    impl Readable for Psp {
        type T = u32;
        type R = RAS_MBOX::Register;
        fn get(&self) -> u32 {
            self.value.get()
        }
    }
    impl Writeable for Psp {
        type T = u32;
        type R = RAS_MBOX::Register;
        fn set(&self, value: u32) {
            assert_eq!(value >> 31, 0, "DONE is written 0");
            let command = RAS_MBOX::COMMAND.read(value);
            let word = (self.address >> (16 * command)) as u32 & 0xffff;
            self.value
                .set(value & 0x7000_0000 | 1 << 31 | self.status << 24 | command << 16 | word);
        }
    }

    #[test]
    fn buffer_words_assemble_and_must_be_the_reserved_hole() {
        let hole = 0x60_4e90_0000..0x60_4ea0_0000;
        let psp = Psp {
            value: Cell::new(0x3000_0000),
            address: 0x60_4e90_0000,
            status: 0,
        };
        let mailbox = Mailbox::new(&psp);
        assert_eq!(mailbox.buffer(&Clock, &hole), Ok(0x60_4e90_0000));
        assert_eq!(psp.value.get() & 0x7000_0000, 0x3000_0000);
        assert_eq!(
            mailbox.buffer(&Clock, &(0..0x1000)),
            Err(Error::Placement(0x60_4e90_0000))
        );
        let misaligned = Psp {
            value: Cell::new(0x3000_0000),
            address: 0x60_4e90_0002,
            status: 0,
        };
        assert_eq!(
            Mailbox::new(&misaligned).buffer(&Clock, &hole),
            Err(Error::Placement(0x60_4e90_0002))
        );
        let tail = Psp {
            address: hole.end - 4,
            ..misaligned
        };
        assert_eq!(
            Mailbox::new(&tail).buffer(&Clock, &hole),
            Err(Error::Placement(hole.end - 4))
        );
        let failing = Psp { status: 2, ..psp };
        assert_eq!(
            Mailbox::new(&failing).buffer(&Clock, &hole),
            Err(Error::Status {
                command: 0,
                status: 2
            })
        );
        let closed = Psp {
            value: Cell::new(u32::MAX),
            ..failing
        };
        assert_eq!(
            Mailbox::new(&closed).buffer(&Clock, &hole),
            Err(Error::Unavailable)
        );
        assert_eq!(RAS_MBOX::COMMAND.read(EXECUTE), 4);
    }

    #[test]
    fn ras_einj_is_a_twelve_byte_enable() {
        let buffer = super::super::C2pBuffer::new(RasEinj::ENABLE);
        assert_eq!(buffer.header.size, 12);
        assert!(RasEinj::supported(Variant::Gn));
        assert!(!RasEinj::supported(Variant::Ssp));
    }

    #[test]
    fn prepare_bounds_the_trigger_table() {
        let mut memory = [0xa5a5_a5a5_a5a5_a5a5u64; buffer::Real::<MmioBus>::SIZE / 8];
        memory[0] = 0x8000_01f8;
        let base = memory.as_mut_ptr() as u64;
        // SAFETY: host memory of the buffer's size and alignment.
        assert_eq!(
            unsafe { prepare(base, &[0x5a; 0x81]) }.map(|t| t.get()),
            Err(Error::TriggerTable(0x81))
        );
        assert_eq!(
            unsafe { prepare(base, &[0x5a; 0x30]) }.map(|t| t.get()),
            Ok(0x8000_01f8)
        );
    }
}
