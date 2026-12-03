//! PPTT (Processor Properties Topology Table), ACPI 6.5 §5.2.30.

use acpi_tables::sdt::Sdt;
use alloc::vec::Vec;
use zerocopy::little_endian::{U16, U32};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

const TYPE_PROCESSOR: u8 = 0;
const TYPE_CACHE: u8 = 1;

/// Processor Hierarchy Node flags (ACPI 6.5 Table 5.158).
pub mod proc_flags {
    pub const PHYSICAL_PACKAGE: u32 = 1 << 0;
    pub const ACPI_PROCESSOR_ID_VALID: u32 = 1 << 1;
    pub const PROCESSOR_IS_THREAD: u32 = 1 << 2;
    pub const NODE_IS_LEAF: u32 = 1 << 3;
    pub const IDENTICAL_IMPLEMENTATION: u32 = 1 << 4;
}

/// Cache Type Structure valid flags (ACPI 6.5 Table 5.159).
pub mod cache_flags {
    pub const SIZE_VALID: u32 = 1 << 0;
    pub const SETS_VALID: u32 = 1 << 1;
    pub const ASSOCIATIVITY_VALID: u32 = 1 << 2;
    pub const ALLOCATION_TYPE_VALID: u32 = 1 << 3;
    pub const CACHE_TYPE_VALID: u32 = 1 << 4;
    pub const WRITE_POLICY_VALID: u32 = 1 << 5;
    pub const LINE_SIZE_VALID: u32 = 1 << 6;
    pub const ALL_VALID: u32 = 0x7F;
}

/// Cache attributes byte (ACPI 6.5 Table 5.159).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CacheType {
    Data = 0,
    Instruction = 1,
    Unified = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AllocationType {
    ReadAllocate = 0,
    WriteAllocate = 1,
    ReadWriteAllocate = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WritePolicy {
    WriteBack = 0,
    WriteThrough = 1,
}

/// Handle to a node already appended to [`PpttBuilder`], holding its byte
/// offset from the start of the PPTT table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeOffset(pub u32);

/// Parameters for one Cache Type Structure (Type 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cache {
    pub next_level: Option<NodeOffset>,
    pub size: u32,
    pub sets: u32,
    pub associativity: u8,
    pub cache_type: CacheType,
    pub allocation: AllocationType,
    pub write_policy: WritePolicy,
    pub line_size: u16,
}

#[repr(C)]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned,
)]
struct ProcessorHeader {
    kind: u8,
    length: u8,
    reserved: U16,
    flags: U32,
    parent: U32,
    acpi_processor_id: U32,
    num_private_resources: U32,
}

#[repr(C)]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned,
)]
struct CacheWire {
    kind: u8,
    length: u8,
    reserved: U16,
    flags: U32,
    next_level_of_cache: U32,
    size: U32,
    number_of_sets: U32,
    associativity: u8,
    attributes: u8,
    line_size: U16,
}

const _: () = assert!(core::mem::size_of::<ProcessorHeader>() == 20);
const _: () = assert!(core::mem::size_of::<CacheWire>() == 24);

/// Incremental builder for a PPTT (ACPI 6.3/6.4 revision 2: 24-byte Cache Type
/// Structures without the revision 3 Cache ID field) that tracks exact
/// table-relative offsets and validates cross-node references.
pub struct PpttBuilder {
    body: Vec<u8>,
    caches: Vec<NodeOffset>,
    processors: Vec<NodeOffset>,
}

impl Default for PpttBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl PpttBuilder {
    pub fn new() -> Self {
        Self {
            body: Vec::new(),
            caches: Vec::new(),
            processors: Vec::new(),
        }
    }

    fn current_offset(&self) -> NodeOffset {
        NodeOffset(36 + self.body.len() as u32)
    }

    /// Append a Cache Type Structure (Type 1) and return its table offset, or
    /// `None` if `next_level` does not reference an already-emitted cache node.
    pub fn add_cache(&mut self, cache: &Cache) -> Option<NodeOffset> {
        if let Some(next) = cache.next_level
            && !self.caches.contains(&next)
        {
            return None;
        }
        let offset = self.current_offset();
        let attributes = (cache.allocation as u8)
            | ((cache.cache_type as u8) << 2)
            | ((cache.write_policy as u8) << 4);
        let wire = CacheWire {
            kind: TYPE_CACHE,
            length: core::mem::size_of::<CacheWire>() as u8,
            reserved: U16::new(0),
            flags: U32::new(cache_flags::ALL_VALID),
            next_level_of_cache: U32::new(cache.next_level.map_or(0, |n| n.0)),
            size: U32::new(cache.size),
            number_of_sets: U32::new(cache.sets),
            associativity: cache.associativity,
            attributes,
            line_size: U16::new(cache.line_size),
        };
        self.body.extend_from_slice(wire.as_bytes());
        self.caches.push(offset);
        Some(offset)
    }

    /// Append a Processor Hierarchy Node (Type 0) and return its table offset,
    /// or `None` if `private_resources` would overflow the 8-bit node length
    /// (more than 58 resources) or any handle is not an already-emitted node.
    pub fn add_processor(
        &mut self,
        flags: u32,
        parent: Option<NodeOffset>,
        acpi_processor_id: u32,
        private_resources: &[NodeOffset],
    ) -> Option<NodeOffset> {
        if let Some(p) = parent
            && !self.processors.contains(&p)
        {
            return None;
        }
        if !private_resources.iter().all(|r| self.caches.contains(r)) {
            return None;
        }
        let length = core::mem::size_of::<ProcessorHeader>()
            .checked_add(private_resources.len().checked_mul(4)?)?;
        let length_u8 = u8::try_from(length).ok()?;
        let offset = self.current_offset();
        let header = ProcessorHeader {
            kind: TYPE_PROCESSOR,
            length: length_u8,
            reserved: U16::new(0),
            flags: U32::new(flags),
            parent: U32::new(parent.map_or(0, |n| n.0)),
            acpi_processor_id: U32::new(acpi_processor_id),
            num_private_resources: U32::new(private_resources.len() as u32),
        };
        self.body.extend_from_slice(header.as_bytes());
        for res in private_resources {
            self.body.extend_from_slice(&res.0.to_le_bytes());
        }
        self.processors.push(offset);
        Some(offset)
    }

    /// Finalize into a complete, checksummed PPTT table.
    pub fn build(self) -> Vec<u8> {
        let mut sdt = Sdt::new(
            *b"PPTT",
            36,
            2,
            crate::OEM_ID,
            crate::OEM_TABLE_ID,
            crate::OEM_REVISION,
        );
        sdt.append_slice(&self.body);
        crate::serialize(&sdt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pptt_package_core_and_cache_offsets() {
        let mut b = PpttBuilder::new();
        let l2 = b
            .add_cache(&Cache {
                next_level: None,
                size: 1024 * 1024,
                sets: 1024,
                associativity: 16,
                cache_type: CacheType::Unified,
                allocation: AllocationType::ReadWriteAllocate,
                write_policy: WritePolicy::WriteBack,
                line_size: 64,
            })
            .unwrap();
        assert_eq!(l2.0, 36);
        let l1d = b
            .add_cache(&Cache {
                next_level: Some(l2),
                size: 32 * 1024,
                sets: 64,
                associativity: 8,
                cache_type: CacheType::Data,
                allocation: AllocationType::ReadWriteAllocate,
                write_policy: WritePolicy::WriteBack,
                line_size: 64,
            })
            .unwrap();
        assert_eq!(l1d.0, 60);
        // Reject dangling cache reference.
        assert!(
            b.add_cache(&Cache {
                next_level: Some(NodeOffset(999)),
                size: 32 * 1024,
                sets: 64,
                associativity: 8,
                cache_type: CacheType::Data,
                allocation: AllocationType::ReadWriteAllocate,
                write_policy: WritePolicy::WriteBack,
                line_size: 64,
            })
            .is_none()
        );
        let pkg = b
            .add_processor(
                proc_flags::PHYSICAL_PACKAGE | proc_flags::IDENTICAL_IMPLEMENTATION,
                None,
                0,
                &[],
            )
            .unwrap();
        assert_eq!(pkg.0, 84);
        let core = b
            .add_processor(
                proc_flags::ACPI_PROCESSOR_ID_VALID | proc_flags::NODE_IS_LEAF,
                Some(pkg),
                0,
                &[l1d],
            )
            .unwrap();
        assert_eq!(core.0, 104);

        // Reject processor handles as private resources (ACPI 6.5 §5.2.30.1).
        assert!(b.add_processor(0, Some(pkg), 1, &[pkg]).is_none());

        // Reject processor nodes whose length would exceed 255 bytes (> 58 resources).
        let too_many = [l1d; 59];
        assert!(b.add_processor(0, None, 1, &too_many).is_none());

        let table = b.build();
        assert_eq!(&table[..4], b"PPTT");
        assert_eq!(table.len(), 36 + 24 + 24 + 20 + 24);
        assert_eq!(table.iter().fold(0u8, |a, &b| a.wrapping_add(b)), 0);
        // L1D next_level points to L2 (offset 36).
        assert_eq!(u32::from_le_bytes(table[68..72].try_into().unwrap()), 36);
        // Core parent points to package (offset 84), private resource points to L1D (offset 60).
        assert_eq!(u32::from_le_bytes(table[112..116].try_into().unwrap()), 84);
        assert_eq!(u32::from_le_bytes(table[124..128].try_into().unwrap()), 60);
    }
}
