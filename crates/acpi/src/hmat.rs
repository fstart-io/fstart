//! HMAT (Heterogeneous Memory Attribute Table), ACPI 6.5 §5.2.28.

use acpi_tables::sdt::Sdt;
use alloc::vec::Vec;
use zerocopy::little_endian::{U16, U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

/// HMAT structure types (ACPI 6.5 Table 5.146).
const TYPE_MEMORY_PROXIMITY_DOMAIN: u16 = 0;
const TYPE_SYSTEM_LOCALITY_INFO: u16 = 1;

/// Memory hierarchy level for System Locality Latency and Bandwidth
/// Information (`SLLBIS`, ACPI 6.5 Table 5.148).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MemoryHierarchy {
    Memory = 0,
    FirstLevelCache = 1,
    SecondLevelCache = 2,
    ThirdLevelCache = 3,
}

/// SLLBIS flag bit 4: `min_transfer_size` qualifies the access attributes
/// (ACPI 6.5 Table 5.148).
const SLLBIS_FLAG_MIN_TRANSFER_SIZE: u8 = 1 << 4;

/// Data type for `SLLBIS` entries (ACPI 6.5 Table 5.148).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DataType {
    AccessLatency = 0,
    ReadLatency = 1,
    WriteLatency = 2,
    AccessBandwidth = 3,
    ReadBandwidth = 4,
    WriteBandwidth = 5,
}

/// Type 0: Memory Proximity Domain Attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryDomain {
    /// Initiator proximity domain, if attached to one.
    pub initiator: Option<u32>,
    /// Memory proximity domain (matches SRAT).
    pub memory: u32,
}

/// Type 1: System Locality Latency and Bandwidth Information (`SLLBIS`).
#[derive(Debug, Clone, Copy)]
pub struct LocalityInfo<'a> {
    pub hierarchy: MemoryHierarchy,
    pub data_type: DataType,
    /// Optional minimum transfer size qualification (sets SLLBIS flag bit 4).
    pub min_transfer_size: Option<u8>,
    /// Unit of each entry (picoseconds for latency, MB/s for bandwidth).
    pub entry_base_unit: u64,
    pub initiators: &'a [u32],
    pub targets: &'a [u32],
    /// Row-major `initiators.len() * targets.len()` matrix (`0xFFFF` = unreachable).
    pub entries: &'a [u16],
}

#[repr(C)]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned,
)]
struct HmatPrefix {
    reserved: U32,
}

#[repr(C)]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned,
)]
struct MemoryDomainWire {
    kind: U16,
    reserved1: U16,
    length: U32,
    flags: U16,
    reserved2: U16,
    initiator_domain: U32,
    memory_domain: U32,
    reserved3: [u8; 20],
}

#[repr(C)]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned,
)]
struct SllbisHeader {
    kind: U16,
    reserved1: U16,
    length: U32,
    flags: u8,
    data_type: u8,
    min_transfer_size: u8,
    reserved2: u8,
    num_initiators: U32,
    num_targets: U32,
    reserved3: U32,
    entry_base_unit: U64,
}

const _: () = assert!(core::mem::size_of::<HmatPrefix>() == 4);
const _: () = assert!(core::mem::size_of::<MemoryDomainWire>() == 40);
const _: () = assert!(core::mem::size_of::<SllbisHeader>() == 32);

/// Build an HMAT (revision 2). Returns `None` if any `LocalityInfo` matrix
/// length does not match `initiators.len() * targets.len()`.
pub fn build_hmat(domains: &[MemoryDomain], localities: &[LocalityInfo<'_>]) -> Option<Vec<u8>> {
    for info in localities {
        if info.initiators.len().checked_mul(info.targets.len())? != info.entries.len() {
            return None;
        }
    }
    let mut sdt = Sdt::new(
        *b"HMAT",
        36 + core::mem::size_of::<HmatPrefix>() as u32,
        2,
        crate::OEM_ID,
        crate::OEM_TABLE_ID,
        crate::OEM_REVISION,
    );
    sdt.write_bytes(
        36,
        HmatPrefix {
            reserved: U32::new(0),
        }
        .as_bytes(),
    );
    for dom in domains {
        let (flags, initiator_domain) = match dom.initiator {
            Some(init) => (1u16, init),
            None => (0u16, 0),
        };
        sdt.append_slice(
            MemoryDomainWire {
                kind: U16::new(TYPE_MEMORY_PROXIMITY_DOMAIN),
                reserved1: U16::new(0),
                length: U32::new(core::mem::size_of::<MemoryDomainWire>() as u32),
                flags: U16::new(flags),
                reserved2: U16::new(0),
                initiator_domain: U32::new(initiator_domain),
                memory_domain: U32::new(dom.memory),
                reserved3: [0; 20],
            }
            .as_bytes(),
        );
    }
    for info in localities {
        let len = core::mem::size_of::<SllbisHeader>()
            + info.initiators.len() * 4
            + info.targets.len() * 4
            + info.entries.len() * 2;
        let (mts_flag, min_transfer_size) = match info.min_transfer_size {
            Some(size) => (SLLBIS_FLAG_MIN_TRANSFER_SIZE, size),
            None => (0, 0),
        };
        sdt.append_slice(
            SllbisHeader {
                kind: U16::new(TYPE_SYSTEM_LOCALITY_INFO),
                reserved1: U16::new(0),
                length: U32::new(len as u32),
                flags: (info.hierarchy as u8) | mts_flag,
                data_type: info.data_type as u8,
                min_transfer_size,
                reserved2: 0,
                num_initiators: U32::new(info.initiators.len() as u32),
                num_targets: U32::new(info.targets.len() as u32),
                reserved3: U32::new(0),
                entry_base_unit: U64::new(info.entry_base_unit),
            }
            .as_bytes(),
        );
        for &init in info.initiators {
            sdt.append_slice(&init.to_le_bytes());
        }
        for &target in info.targets {
            sdt.append_slice(&target.to_le_bytes());
        }
        for &entry in info.entries {
            sdt.append_slice(&entry.to_le_bytes());
        }
    }
    Some(crate::serialize(&sdt))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmat_domains_and_sllbis_matrix() {
        let domains = [
            MemoryDomain {
                initiator: Some(0),
                memory: 0,
            },
            MemoryDomain {
                initiator: None,
                memory: 1,
            },
        ];
        let localities = [LocalityInfo {
            hierarchy: MemoryHierarchy::Memory,
            data_type: DataType::AccessLatency,
            min_transfer_size: None,
            entry_base_unit: 1000, // 1 ns per unit
            initiators: &[0],
            targets: &[0, 1],
            entries: &[80, 180],
        }];
        let table = build_hmat(&domains, &localities).unwrap();
        assert_eq!(&table[..4], b"HMAT");
        // 40 (header + prefix) + 2*40 (type 0) + (32 + 4 + 8 + 4 = 48) (type 1)
        assert_eq!(table.len(), 40 + 80 + 48);
        assert_eq!(table.iter().fold(0u8, |a, &b| a.wrapping_add(b)), 0);
        // First MemoryDomain: initiator valid (flag 1), initiator 0, memory 0.
        assert_eq!(u16::from_le_bytes(table[48..50].try_into().unwrap()), 1);
        // Second MemoryDomain: initiator invalid (flag 0), memory 1.
        assert_eq!(u16::from_le_bytes(table[88..90].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(table[96..100].try_into().unwrap()), 1);
        // SLLBIS: type 1, length 48, flags = Memory (0x00) without min_transfer_size bit.
        assert_eq!(u16::from_le_bytes(table[120..122].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(table[124..128].try_into().unwrap()), 48);
        assert_eq!(table[128], 0x00);

        // Some(min_transfer_size) sets SLLBIS flag bit 4 (0x10) alongside
        // FirstLevelCache (0x01) -> 0x11.
        let qualified = [LocalityInfo {
            hierarchy: MemoryHierarchy::FirstLevelCache,
            min_transfer_size: Some(1),
            ..localities[0]
        }];
        let qtable = build_hmat(&domains, &qualified).unwrap();
        assert_eq!(qtable[128], 0x11);
        assert_eq!(qtable[130], 1);

        // Mismatched matrix length fails closed.
        let bad = [LocalityInfo {
            entries: &[80],
            ..localities[0]
        }];
        assert!(build_hmat(&domains, &bad).is_none());
    }
}
