//! DMAR (DMA Remapping) table builder, Intel VT-d specification.
//!
//! Covers the remapping hardware units (DRHD), their PCI endpoint and
//! interrupt-remapping scopes (IOAPIC/HPET), and reserved memory regions
//! (RMRR).

use acpi_tables::sdt::Sdt;
use alloc::vec::Vec;
use zerocopy::byteorder::{LE, U16, U64};
use zerocopy::{Immutable, IntoBytes};

/// DMAR fields after the 36-byte SDT header.
#[repr(C)]
#[derive(IntoBytes, Immutable)]
struct DmarHeader {
    host_address_width: u8,
    flags: u8,
    _reserved: [u8; 10],
}

/// DRHD remapping-structure header.
#[repr(C)]
#[derive(IntoBytes, Immutable)]
struct DrhdHeader {
    kind: U16<LE>,
    length: U16<LE>,
    flags: u8,
    /// Register-set size as 2^n 4 KiB pages.
    size: u8,
    segment: U16<LE>,
    base: U64<LE>,
}

/// RMRR remapping-structure header.
#[repr(C)]
#[derive(IntoBytes, Immutable)]
struct RmrrHeader {
    kind: U16<LE>,
    length: U16<LE>,
    _reserved: U16<LE>,
    segment: U16<LE>,
    base: U64<LE>,
    limit: U64<LE>,
}

/// Device scope with a single-level PCI path.
#[repr(C)]
#[derive(IntoBytes, Immutable)]
struct EndpointScope {
    kind: u8,
    length: u8,
    _reserved: U16<LE>,
    enumeration_id: u8,
    start_bus: u8,
    device: u8,
    function: u8,
}

const DRHD: u16 = 0;
const RMRR: u16 = 1;
const DRHD_INCLUDE_PCI_ALL: u8 = 1;
const SCOPE_PCI_ENDPOINT: u8 = 1;
const SCOPE_IOAPIC: u8 = 3;
const SCOPE_MSI_CAPABLE_HPET: u8 = 4;

/// One remapping unit with a 4 KiB register set.
#[derive(Debug, Clone, Copy)]
pub struct Drhd<'a> {
    /// Covers every device on the segment not claimed by another unit.
    pub include_pci_all: bool,
    pub segment: u16,
    pub base: u64,
    /// PCI endpoints as `(bus, device, function)`.
    pub endpoints: &'a [(u8, u8, u8)],
}

/// A fixed interrupt source remapped by one DRHD in its PCI segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterruptSource {
    IoApic(u8),
    Hpet(u8),
}

/// Interrupt-remapping scope attached to a specific DRHD base address.
#[derive(Debug, Clone, Copy)]
pub struct InterruptScope {
    pub unit_base: u64,
    pub source: InterruptSource,
    pub bdf: (u8, u8, u8),
}

/// Reserved memory requiring identity mapping for these PCI endpoints.
/// Bounds are inclusive, page aligned (limit ends at the final page's last
/// byte). This record does not reserve E820 backing or authorize firmware DMA.
#[derive(Debug, Clone, Copy)]
pub struct Rmrr<'a> {
    pub segment: u16,
    pub base: u64,
    pub limit: u64,
    pub endpoints: &'a [(u8, u8, u8)],
}

fn append_scope(table: &mut Sdt, kind: u8, enumeration_id: u8, (bus, dev, func): (u8, u8, u8)) {
    assert!(dev < 32 && func < 8);
    table.append_slice(
        EndpointScope {
            kind,
            length: core::mem::size_of::<EndpointScope>() as u8,
            _reserved: 0.into(),
            enumeration_id,
            start_bus: bus,
            device: dev,
            function: func,
        }
        .as_bytes(),
    );
}

/// Build a DMAR table. `host_address_width` is the DMA physical address
/// width minus one, as the specification encodes it.
#[must_use]
pub fn dmar(host_address_width: u8, units: &[Drhd<'_>]) -> Vec<u8> {
    dmar_with_reserved(host_address_width, units, &[])
}

/// DMAR with actual reserved identity mappings. Interrupt remapping remains
/// unadvertised; callers must not infer protection from these descriptions.
#[must_use]
pub fn dmar_with_reserved(
    host_address_width: u8,
    units: &[Drhd<'_>],
    reserved: &[Rmrr<'_>],
) -> Vec<u8> {
    dmar_with_interrupts(host_address_width, units, &[], reserved)
}

/// Build a DMAR table including interrupt-remapping scopes and RMRRs.
/// All DRHD hardware units precede RMRR entries, as required by the VT-d spec.
#[must_use]
pub fn dmar_with_interrupts(
    host_address_width: u8,
    units: &[Drhd<'_>],
    interrupts: &[InterruptScope],
    reserved: &[Rmrr<'_>],
) -> Vec<u8> {
    assert!((31..=63).contains(&host_address_width));
    let mut table = Sdt::new(
        *b"DMAR",
        36,
        1,
        crate::OEM_ID,
        crate::OEM_TABLE_ID,
        crate::OEM_REVISION,
    );
    table.append_slice(
        DmarHeader {
            host_address_width,
            flags: u8::from(!interrupts.is_empty()),
            _reserved: [0; 10],
        }
        .as_bytes(),
    );
    let scope_len = core::mem::size_of::<EndpointScope>();
    for unit in units {
        let intr_count = interrupts
            .iter()
            .filter(|s| s.unit_base == unit.base)
            .count();
        let length =
            core::mem::size_of::<DrhdHeader>() + (unit.endpoints.len() + intr_count) * scope_len;
        table.append_slice(
            DrhdHeader {
                kind: DRHD.into(),
                length: u16::try_from(length).expect("DRHD length").into(),
                flags: if unit.include_pci_all {
                    DRHD_INCLUDE_PCI_ALL
                } else {
                    0
                },
                size: 0,
                segment: unit.segment.into(),
                base: unit.base.into(),
            }
            .as_bytes(),
        );
        for &bdf in unit.endpoints {
            append_scope(&mut table, SCOPE_PCI_ENDPOINT, 0, bdf);
        }
        for scope in interrupts.iter().filter(|s| s.unit_base == unit.base) {
            let (kind, id) = match scope.source {
                InterruptSource::IoApic(id) => (SCOPE_IOAPIC, id),
                InterruptSource::Hpet(id) => (SCOPE_MSI_CAPABLE_HPET, id),
            };
            append_scope(&mut table, kind, id, scope.bdf);
        }
    }
    for region in reserved {
        assert!(
            region.base <= region.limit
                && region.base & 0xfff == 0
                && region.limit & 0xfff == 0xfff
                && !region.endpoints.is_empty(),
            "invalid reserved DMA range"
        );
        let length = core::mem::size_of::<RmrrHeader>() + region.endpoints.len() * scope_len;
        table.append_slice(
            RmrrHeader {
                kind: RMRR.into(),
                length: u16::try_from(length).expect("RMRR length").into(),
                _reserved: 0.into(),
                segment: region.segment.into(),
                base: region.base.into(),
                limit: region.limit.into(),
            }
            .as_bytes(),
        );
        for &bdf in region.endpoints {
            append_scope(&mut table, SCOPE_PCI_ENDPOINT, 0, bdf);
        }
    }
    table.as_slice().to_vec()
}
