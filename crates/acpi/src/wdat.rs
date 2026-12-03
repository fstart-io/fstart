//! WDAT (Watchdog Action Table), Microsoft Hardware Watchdog Timers Design
//! Specification.

use acpi_tables::gas::GAS;
use acpi_tables::sdt::Sdt;
use alloc::vec::Vec;
use zerocopy::little_endian::{U16, U32};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

use crate::WireGas;

/// Watchdog header flags.
pub mod flags {
    /// Hardware watchdog is enabled.
    pub const ENABLED: u8 = 1 << 0;
    /// Watchdog is stopped while the system is in a sleep state.
    pub const STOPPED_IN_SLEEP_STATE: u8 = 1 << 7;
}

/// WDAT watchdog actions (spec Table 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Action {
    Reset = 0x01,
    GetCurrentCountdown = 0x04,
    GetCountdown = 0x05,
    SetCountdown = 0x06,
    GetRunningState = 0x08,
    SetRunningState = 0x09,
    GetStoppedState = 0x0A,
    SetStoppedState = 0x0B,
    GetReboot = 0x10,
    SetReboot = 0x11,
    GetShutdown = 0x12,
    SetShutdown = 0x13,
    GetStatus = 0x20,
    SetStatus = 0x21,
}

/// WDAT instruction opcodes (spec Table 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Instruction {
    ReadValue = 0x00,
    ReadCountdown = 0x01,
    WriteValue = 0x02,
    WriteCountdown = 0x03,
}

/// Instruction flag: preserve untouched register bits on write.
pub const PRESERVE_REGISTER: u8 = 0x80;

/// Optional PCI location of the watchdog; `None` encodes `0x00FF / 0xFF`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PciLocation {
    pub segment: u16,
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

/// One WDAT instruction entry.
#[derive(Debug, Clone, Copy)]
pub struct Entry {
    pub action: Action,
    pub instruction: Instruction,
    pub preserve_register: bool,
    pub register: GAS,
    pub value: u32,
    pub mask: u32,
}

/// Parameters for [`build_wdat`].
#[derive(Debug, Clone, Copy)]
pub struct WdatConfig<'a> {
    pub pci: Option<PciLocation>,
    pub timer_period_ms: u32,
    pub max_count: u32,
    pub min_count: u32,
    pub flags: u8,
    pub entries: &'a [Entry],
}

#[repr(C)]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned,
)]
struct WdatBody {
    watchdog_header_length: U32,
    pci_segment: U16,
    pci_bus: u8,
    pci_device: u8,
    pci_function: u8,
    reserved1: [u8; 3],
    timer_period_ms: U32,
    max_count: U32,
    min_count: U32,
    flags: u8,
    reserved2: [u8; 3],
    entry_count: U32,
}

#[repr(C)]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned,
)]
struct WdatEntry {
    action: u8,
    instruction: u8,
    reserved: U16,
    register: WireGas,
    value: U32,
    mask: U32,
}

const _: () = assert!(core::mem::size_of::<WdatBody>() == 32);
const _: () = assert!(core::mem::size_of::<WdatEntry>() == 24);

/// Build a WDAT table (revision 1).
pub fn build_wdat(config: &WdatConfig<'_>) -> Vec<u8> {
    let (seg, bus, dev, func) = config
        .pci
        .map(|p| (p.segment, p.bus, p.device, p.function))
        .unwrap_or((0x00FF, 0xFF, 0xFF, 0xFF));
    let mut sdt = Sdt::new(
        *b"WDAT",
        36 + core::mem::size_of::<WdatBody>() as u32,
        1,
        crate::OEM_ID,
        crate::OEM_TABLE_ID,
        crate::OEM_REVISION,
    );
    sdt.write_bytes(
        36,
        WdatBody {
            // Watchdog Header length (32 bytes, offsets 36..68 including entry_count).
            watchdog_header_length: U32::new(32),
            pci_segment: U16::new(seg),
            pci_bus: bus,
            pci_device: dev,
            pci_function: func,
            reserved1: [0; 3],
            timer_period_ms: U32::new(config.timer_period_ms),
            max_count: U32::new(config.max_count),
            min_count: U32::new(config.min_count),
            flags: config.flags,
            reserved2: [0; 3],
            entry_count: U32::new(config.entries.len() as u32),
        }
        .as_bytes(),
    );
    for entry in config.entries {
        let instruction = entry.instruction as u8
            | if entry.preserve_register {
                PRESERVE_REGISTER
            } else {
                0
            };
        sdt.append_slice(
            WdatEntry {
                action: entry.action as u8,
                instruction,
                reserved: U16::new(0),
                register: WireGas::from(&entry.register),
                value: U32::new(entry.value),
                mask: U32::new(entry.mask),
            }
            .as_bytes(),
        );
    }
    crate::serialize(&sdt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use acpi_tables::gas::{AccessSize, AddressSpace};

    #[test]
    fn wdat_header_entries_and_checksum() {
        let ctrl = GAS::new(
            AddressSpace::SystemMemory,
            32,
            0,
            AccessSize::DwordAccess,
            0xfeb0_0000,
        );
        let count = GAS::new(
            AddressSpace::SystemMemory,
            32,
            0,
            AccessSize::DwordAccess,
            0xfeb0_0004,
        );
        let entries = [
            Entry {
                action: Action::Reset,
                instruction: Instruction::WriteValue,
                preserve_register: true,
                register: ctrl,
                value: 1 << 7,
                mask: 1 << 7,
            },
            Entry {
                action: Action::SetCountdown,
                instruction: Instruction::WriteCountdown,
                preserve_register: false,
                register: count,
                value: 0,
                mask: 0xffff,
            },
        ];
        let table = build_wdat(&WdatConfig {
            pci: None,
            timer_period_ms: 1000,
            max_count: 0xffff,
            min_count: 1,
            flags: flags::ENABLED | flags::STOPPED_IN_SLEEP_STATE,
            entries: &entries,
        });
        assert_eq!(&table[..4], b"WDAT");
        assert_eq!(table.len(), 68 + 2 * 24);
        assert_eq!(table.iter().fold(0u8, |a, &b| a.wrapping_add(b)), 0);
        // Watchdog header length = 32, PCI = 0x00FF/0xFF, entry_count = 2.
        assert_eq!(u32::from_le_bytes(table[36..40].try_into().unwrap()), 32);
        assert_eq!(&table[40..45], &[0xFF, 0x00, 0xFF, 0xFF, 0xFF]);
        assert_eq!(u32::from_le_bytes(table[64..68].try_into().unwrap()), 2);
        // First entry: Reset, WriteValue | PRESERVE_REGISTER.
        assert_eq!(table[68], Action::Reset as u8);
        assert_eq!(table[69], Instruction::WriteValue as u8 | PRESERVE_REGISTER);
        assert_eq!(
            u64::from_le_bytes(table[76..84].try_into().unwrap()),
            0xfeb0_0000
        );
    }
}
