//! SLIT (System Locality Distance Information Table), ACPI 6.5 §5.2.17.

use acpi_tables::sdt::Sdt;
use alloc::vec::Vec;
use zerocopy::{Immutable, IntoBytes, little_endian::U64};

#[derive(IntoBytes, Immutable)]
#[repr(C)]
struct SlitTablePrefix {
    locality_count: U64,
}

/// Distance of a locality to itself.
pub const LOCAL: u8 = 10;
/// An unreachable locality.
pub const UNREACHABLE: u8 = 0xff;

/// Build the SLIT from `n` localities and `distance(i, j)`. The diagonal is
/// always [`LOCAL`]; other values below it are invalid per the spec and are
/// raised to `LOCAL + 1`.
pub fn build_slit(n: usize, distance: impl Fn(usize, usize) -> u8) -> Vec<u8> {
    let matrix: Vec<u8> = (0..n * n)
        .map(|k| (k / n, k % n))
        .map(|(i, j)| match i == j {
            true => LOCAL,
            false => distance(i, j).max(LOCAL + 1),
        })
        .collect();
    let mut sdt = Sdt::new(
        *b"SLIT",
        36 + core::mem::size_of::<SlitTablePrefix>() as u32,
        1,
        crate::OEM_ID,
        crate::OEM_TABLE_ID,
        crate::OEM_REVISION,
    );
    sdt.write_bytes(
        36,
        SlitTablePrefix {
            locality_count: U64::new(n as u64),
        }
        .as_bytes(),
    );
    sdt.append_slice(&matrix);
    crate::serialize(&sdt)
}
