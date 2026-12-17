//! PCCT (Platform Communications Channel Table), ACPI 6.5 §14.1, with
//! generic (type 0) subspaces.

use acpi_tables::gas::GAS;
use acpi_tables::sdt::Sdt;
use alloc::vec::Vec;
use zerocopy::little_endian::{U16, U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

use crate::WireGas;

#[repr(C)]
#[derive(Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
struct GenericPccSubspace {
    kind: u8,
    length: u8,
    reserved: [u8; 6],
    base: U64,
    length_bytes: U64,
    doorbell: WireGas,
    doorbell_preserve: U64,
    doorbell_write: U64,
    nominal_latency_us: U32,
    max_periodic_access_rate: U32,
    min_request_turnaround_us: U16,
}

const _: () = assert!(core::mem::size_of::<GenericPccSubspace>() == SUBSPACE_LEN as usize);

/// A generic communication subspace (type 0, 62 bytes).
#[derive(Debug, Clone, Copy)]
pub struct GenericSubspace {
    /// Shared memory region.
    pub base: u64,
    pub length: u64,
    /// Doorbell register; the OS writes `(old & preserve) | write`.
    pub doorbell: GAS,
    pub doorbell_preserve: u64,
    pub doorbell_write: u64,
    pub nominal_latency_us: u32,
    /// Maximum periodic accesses per minute (0 = no limit).
    pub max_periodic_access_rate: u32,
    pub min_request_turnaround_us: u16,
}

const HEADER: u32 = 48;
const SUBSPACE_LEN: u8 = 62;

impl GenericSubspace {
    fn wire(&self) -> GenericPccSubspace {
        GenericPccSubspace {
            kind: 0,
            length: SUBSPACE_LEN,
            reserved: [0; 6],
            base: U64::new(self.base),
            length_bytes: U64::new(self.length),
            doorbell: WireGas::from(&self.doorbell),
            doorbell_preserve: U64::new(self.doorbell_preserve),
            doorbell_write: U64::new(self.doorbell_write),
            nominal_latency_us: U32::new(self.nominal_latency_us),
            max_periodic_access_rate: U32::new(self.max_periodic_access_rate),
            min_request_turnaround_us: U16::new(self.min_request_turnaround_us),
        }
    }
}

/// Build the PCCT (revision 2, no platform interrupt). Subspace `i` is PCC
/// subspace `i` of `_CPC` and other PCC register users.
pub fn build_pcct(subspaces: &[GenericSubspace]) -> Vec<u8> {
    let mut sdt = Sdt::new(
        *b"PCCT",
        HEADER,
        2,
        crate::OEM_ID,
        crate::OEM_TABLE_ID,
        crate::OEM_REVISION,
    );
    subspaces
        .iter()
        .for_each(|s| sdt.append_slice(s.wire().as_bytes()));
    crate::serialize(&sdt)
}
