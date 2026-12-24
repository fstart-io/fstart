//! IORT (IO Remapping Table) builder for ARM platforms.
//!
//! ARM DEN 0049E.e (revision 6).  Describes the relationship between
//! PCI devices and GIC ITS for MSI/MSI-X routing, and optionally
//! SMMUv3 for DMA remapping.
//!
//! Minimum viable IORT for SBSA:
//! - ITS Group node (references GIC ITS identifiers from MADT)
//! - Root Complex node (references ITS Group via ID mapping)
//!
//! Without IORT, the OS cannot route PCI MSI/MSI-X through the GIC ITS.

use acpi_tables::sdt::Sdt;
use tock_registers::register_bitfields;
use zerocopy::little_endian::{U16, U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

register_bitfields![u64,
    /// Memory access properties of a root complex (64 bit).
    MEMORY_ACCESS [
        /// Devices are coherent (CCA)...
        CACHE_COHERENCY OFFSET(0) NUMBITS(32) [
            Coherent = 1,
        ],
        /// ...on a coherent path to memory (CPM)...
        COHERENT_PATH OFFSET(56) NUMBITS(1) [],
        /// ...with cacheable, shareable attributes (DACS).
        CACHEABLE_ATTRIBUTES OFFSET(57) NUMBITS(1) [],
    ],
];

register_bitfields![u32,
    /// Flags of an SMMUv3 node (32 bit).
    SMMU_V3_FLAGS [
        COHACC_OVERRIDE OFFSET(0) NUMBITS(1) [],
        PROXIMITY_VALID OFFSET(3) NUMBITS(1) [],
        DEVICE_ID_MAPPING_VALID OFFSET(4) NUMBITS(1) [],
    ],
    /// Flags of an ID mapping (32 bit).
    MAPPING_FLAGS [
        SINGLE OFFSET(0) NUMBITS(1) [],
    ],
];

// ---------------------------------------------------------------------------
// Wire-format structs — alignment-one LE zerocopy mirrors of the IORT spec.
// ---------------------------------------------------------------------------

/// IORT table fields after the 36-byte ACPI SDT header.
#[repr(C)]
#[derive(Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
struct IortTableHeader {
    node_count: U32,
    node_offset: U32,
    reserved: U32,
}

/// IORT node header — common to all node types.
#[repr(C)]
#[derive(Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
struct IortNodeHeader {
    node_type: u8,
    length: U16,
    revision: u8,
    identifier: U32,
    mapping_count: U32,
    mapping_offset: U32,
}

/// Root Complex node-specific data (revision 4, 24 bytes).
#[repr(C)]
#[derive(Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
struct RcNodeData {
    memory_properties: U64,
    ats_attribute: U32,
    pci_segment_number: U32,
    memory_address_limit: u8,
    pasid_capabilities: U16,
    _reserved: u8,
    flags: U32,
}

/// IORT ID mapping entry (20 bytes).
#[repr(C)]
#[derive(Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
struct IdMapping {
    input_base: U32,
    /// Stored as count − 1 per the IORT spec.
    id_count: U32,
    output_base: U32,
    output_reference: U32,
    flags: U32,
}

const ACPI_HDR: usize = 36;
const IORT_HEADER_SIZE: usize = ACPI_HDR + core::mem::size_of::<IortTableHeader>();
const NODE_HEADER_SIZE: usize = core::mem::size_of::<IortNodeHeader>();
const RC_DATA_SIZE: usize = core::mem::size_of::<RcNodeData>();
const ID_MAPPING_SIZE: usize = core::mem::size_of::<IdMapping>();

/// IORT node types.
mod node_type {
    pub const ITS_GROUP: u8 = 0x00;
    pub const ROOT_COMPLEX: u8 = 0x02;
    pub const SMMU_V3: u8 = 0x04;
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// IORT configuration: ITS Group + Root Complex.
///
/// Describes the ITS-to-PCI RID mapping needed for MSI/MSI-X routing.
/// The Root Complex maps all PCI RIDs `[0, id_count)` 1:1 to the ITS Group.
pub struct IortConfig {
    /// GIC ITS identifiers (one per ITS in the system).
    pub its_ids: &'static [u32],
    /// PCI segment number.
    pub pci_segment: u32,
    /// Memory address limit in bits (e.g., 48 for 256 TiB).
    pub memory_address_limit: u8,
    /// Number of PCI Request IDs to map (e.g., 0x10000 for 64K RIDs).
    pub id_count: u32,
}

/// Build an IORT table with a single ITS Group and Root Complex.
///
/// The Root Complex maps all PCI RIDs `[0, config.id_count)` 1:1 to the
/// ITS Group.
pub fn build_iort(config: &IortConfig) -> Sdt {
    let its_count = config.its_ids.len();

    // ITS Group node: header + its_count(4) + identifiers(4 * count).
    let its_node_size = NODE_HEADER_SIZE + 4 + 4 * its_count;

    // Root Complex node: header + rc_data + 1 ID mapping.
    let rc_node_size = NODE_HEADER_SIZE + RC_DATA_SIZE + ID_MAPPING_SIZE;

    let mut sdt = table(IORT_HEADER_SIZE + its_node_size + rc_node_size, 2);
    let its_off = IORT_HEADER_SIZE;
    write_its(&mut sdt, its_off, its_node_size, 0, config.its_ids);
    write_root(
        &mut sdt,
        its_off + its_node_size,
        1,
        RcNodeData {
            memory_properties: U64::ZERO,
            ats_attribute: U32::ZERO,
            pci_segment_number: U32::new(config.pci_segment),
            memory_address_limit: config.memory_address_limit,
            pasid_capabilities: U16::ZERO,
            _reserved: 0,
            flags: U32::ZERO,
        },
        id_mapping(config.id_count.saturating_sub(1), 0, its_off, 0),
    );
    sdt.update_checksum();
    sdt
}

fn table(total_size: usize, node_count: u32) -> Sdt {
    let mut sdt = Sdt::new(
        *b"IORT",
        total_size as u32,
        6,
        crate::OEM_ID,
        crate::OEM_TABLE_ID,
        crate::OEM_REVISION,
    );
    sdt.write_bytes(
        ACPI_HDR,
        IortTableHeader {
            node_count: U32::new(node_count),
            node_offset: U32::new(IORT_HEADER_SIZE as u32),
            reserved: U32::ZERO,
        }
        .as_bytes(),
    );
    sdt
}

fn write_its(
    sdt: &mut Sdt,
    its_off: usize,
    its_node_size: usize,
    identifier: u32,
    its_ids: &[u32],
) {
    sdt.write_bytes(
        its_off,
        IortNodeHeader {
            node_type: node_type::ITS_GROUP,
            length: U16::new(its_node_size as u16),
            revision: 1,
            identifier: U32::new(identifier),
            mapping_count: U32::ZERO,
            mapping_offset: U32::ZERO,
        }
        .as_bytes(),
    );

    // ITS Group node data: its_count + identifiers[].
    let its_data_off = its_off + NODE_HEADER_SIZE;
    sdt.write_bytes(its_data_off, U32::new(its_ids.len() as u32).as_bytes());
    for (i, &id) in its_ids.iter().enumerate() {
        sdt.write_bytes(its_data_off + 4 + i * 4, U32::new(id).as_bytes());
    }
}

fn id_mapping(
    count_minus_one: u32,
    output_base: u32,
    target_offset: usize,
    flags: u32,
) -> IdMapping {
    IdMapping {
        input_base: U32::ZERO,
        id_count: U32::new(count_minus_one),
        output_base: U32::new(output_base),
        output_reference: U32::new(target_offset as u32),
        flags: U32::new(flags),
    }
}

fn write_root(sdt: &mut Sdt, offset: usize, identifier: u32, data: RcNodeData, mapping: IdMapping) {
    const MAPPING_OFFSET: usize = NODE_HEADER_SIZE + RC_DATA_SIZE;
    sdt.write_bytes(
        offset,
        IortNodeHeader {
            node_type: node_type::ROOT_COMPLEX,
            length: U16::new((MAPPING_OFFSET + ID_MAPPING_SIZE) as u16),
            revision: 4,
            identifier: U32::new(identifier),
            mapping_count: U32::new(1),
            mapping_offset: U32::new(MAPPING_OFFSET as u32),
        }
        .as_bytes(),
    );
    sdt.write_bytes(offset + NODE_HEADER_SIZE, data.as_bytes());
    sdt.write_bytes(offset + MAPPING_OFFSET, mapping.as_bytes());
}

#[repr(C)]
#[derive(Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
struct SmmuV3Data {
    base: U64,
    flags: U32,
    reserved: U32,
    vatos: U64,
    model: U32,
    event_gsiv: U32,
    pri_gsiv: U32,
    error_gsiv: U32,
    sync_gsiv: U32,
    proximity_domain: U32,
    device_id_mapping_index: U32,
}

/// A PCI root whose memory path goes through one coherent SMMUv3 and
/// whose endpoints and SMMU itself send MSIs to a dedicated ITS group.
/// This describes the topology to the OS; it never enables DMA in firmware.
#[derive(Clone, Copy)]
pub struct MsiSmmuV3Root {
    pub pci_segment: u16,
    pub smmu_base: u64,
    pub proximity_domain: u32,
    pub its_id: u32,
    /// Device ID of requester ID 0; all 64K requester IDs are contiguous.
    pub device_id_base: u32,
    /// Device ID for MSIs generated by the SMMU itself.
    pub smmu_msi_id: u32,
    pub memory_address_limit: u8,
    pub ats: bool,
}

pub fn build_iort_msi_smmuv3(roots: &[MsiSmmuV3Root]) -> Sdt {
    const ITS_SIZE: usize = NODE_HEADER_SIZE + 8;
    const SMMU_MAPPING_OFFSET: usize = NODE_HEADER_SIZE + core::mem::size_of::<SmmuV3Data>();
    const SMMU_SIZE: usize = SMMU_MAPPING_OFFSET + 2 * ID_MAPPING_SIZE;
    const ROOT_SIZE: usize = NODE_HEADER_SIZE + RC_DATA_SIZE + ID_MAPPING_SIZE;
    const ROUTE_SIZE: usize = ITS_SIZE + SMMU_SIZE + ROOT_SIZE;
    /// The mapping's count is of the IDs after the first.
    const ALL_REQUESTER_IDS: u32 = 0xffff;

    let mut sdt = table(
        IORT_HEADER_SIZE + roots.len() * ROUTE_SIZE,
        (roots.len() * 3) as u32,
    );
    for (index, root) in roots.iter().enumerate() {
        let identifier = (3 * index) as u32;
        let its = IORT_HEADER_SIZE + index * ROUTE_SIZE;
        let smmu = its + ITS_SIZE;
        write_its(&mut sdt, its, ITS_SIZE, identifier, &[root.its_id]);
        sdt.write_bytes(
            smmu,
            IortNodeHeader {
                node_type: node_type::SMMU_V3,
                length: U16::new(SMMU_SIZE as u16),
                revision: 5,
                identifier: U32::new(identifier + 1),
                mapping_count: U32::new(2),
                mapping_offset: U32::new(SMMU_MAPPING_OFFSET as u32),
            }
            .as_bytes(),
        );
        sdt.write_bytes(
            smmu + NODE_HEADER_SIZE,
            SmmuV3Data {
                base: U64::new(root.smmu_base),
                flags: U32::new(
                    (SMMU_V3_FLAGS::COHACC_OVERRIDE::SET
                        + SMMU_V3_FLAGS::PROXIMITY_VALID::SET
                        + SMMU_V3_FLAGS::DEVICE_ID_MAPPING_VALID::SET)
                        .value,
                ),
                reserved: U32::ZERO,
                vatos: U64::ZERO,
                model: U32::ZERO,
                event_gsiv: U32::ZERO,
                pri_gsiv: U32::ZERO,
                error_gsiv: U32::ZERO,
                sync_gsiv: U32::ZERO,
                proximity_domain: U32::new(root.proximity_domain),
                device_id_mapping_index: U32::new(1),
            }
            .as_bytes(),
        );
        let mapping = smmu + SMMU_MAPPING_OFFSET;
        sdt.write_bytes(
            mapping,
            id_mapping(ALL_REQUESTER_IDS, root.device_id_base, its, 0).as_bytes(),
        );
        sdt.write_bytes(
            mapping + ID_MAPPING_SIZE,
            id_mapping(0, root.smmu_msi_id, its, MAPPING_FLAGS::SINGLE::SET.value).as_bytes(),
        );
        write_root(
            &mut sdt,
            smmu + SMMU_SIZE,
            identifier + 2,
            RcNodeData {
                memory_properties: U64::new(
                    (MEMORY_ACCESS::CACHE_COHERENCY::Coherent
                        + MEMORY_ACCESS::COHERENT_PATH::SET
                        + MEMORY_ACCESS::CACHEABLE_ATTRIBUTES::SET)
                        .value,
                ),
                ats_attribute: U32::new(u32::from(root.ats)),
                pci_segment_number: U32::new(root.pci_segment.into()),
                memory_address_limit: root.memory_address_limit,
                pasid_capabilities: U16::ZERO,
                _reserved: 0,
                flags: U32::ZERO,
            },
            id_mapping(ALL_REQUESTER_IDS, 0, smmu, 0),
        );
    }
    sdt.update_checksum();
    sdt
}
