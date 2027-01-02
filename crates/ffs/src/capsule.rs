//! fstart's vendor FMP certificate and RMAP target selection.
//! The signed slot Root selects the RO key.

use crate::slot_state::Slot;

/// EFI GUID 0804e27d-0b55-4eac-9536-2d0dd7d9b38d in wire order. The
/// certificate data is the 96-byte P-384 signature (big-endian r || s).
pub const P384_CERT_TYPE: [u8; 16] = [
    0x7d, 0xe2, 0x04, 0x08, 0x55, 0x0b, 0xac, 0x4e, 0x95, 0x36, 0x2d, 0x0d, 0xd7, 0xd9, 0xb3, 0x8d,
];

/// Slot-independent update region: RO/CrabEFI routes it to the inactive slot.
pub const RW_SLOT: &str = "RW_SLOT";
/// Explicit Slot A update region (used when slot bytes are address-specific,
/// such as rebased Intel FSP-M/FSP-S).
pub const SLOT_A: &str = "SLOT_A";
/// Explicit Slot B update region.
pub const SLOT_B: &str = "SLOT_B";

/// Parse an RMAP-suffixed update body (`<images><manifest><manifest_len:u32>`)
/// and return `(expected_region_name, slot_image)` for `target`.
///
/// Accepts only fstart's canonical manifests:
/// - `RW_SLOT\n` (1 × `slot_size`, valid for Slot A or Slot B)
/// - `SLOT_A\n` (1 × `slot_size`, valid only for Slot A)
/// - `SLOT_B\n` (1 × `slot_size`, valid only for Slot B)
/// - `SLOT_A\nSLOT_B\n` (2 × `slot_size`, selects the slice matching `target`)
#[must_use]
pub fn select_rmap_target(
    body: &[u8],
    target: Slot,
    slot_size: usize,
) -> Option<(&'static str, &[u8])> {
    if slot_size == 0 || target == Slot::Recovery {
        return None;
    }
    let (rest, len_bytes) = body.split_last_chunk::<4>()?;
    let manifest_len = usize::try_from(u32::from_le_bytes(*len_bytes)).ok()?;
    let (images, manifest) = rest.split_at_checked(rest.len().checked_sub(manifest_len)?)?;
    match manifest {
        b"RW_SLOT\n" => (images.len() == slot_size).then_some((RW_SLOT, images)),
        b"SLOT_A\n" => (target == Slot::A && images.len() == slot_size).then_some((SLOT_A, images)),
        b"SLOT_B\n" => (target == Slot::B && images.len() == slot_size).then_some((SLOT_B, images)),
        b"SLOT_A\nSLOT_B\n" => {
            if images.len() != slot_size.checked_mul(2)? {
                return None;
            }
            match target {
                Slot::A => Some((SLOT_A, &images[..slot_size])),
                Slot::B => Some((SLOT_B, &images[slot_size..])),
                Slot::Recovery => None,
            }
        }
        _ => None,
    }
}

/// Use the signed image family as the ESRT identity, not a Rust type name.
/// Set the UUIDv8 version and RFC variant in EFI byte order.
#[must_use]
pub const fn firmware_class(mut family: [u8; 16]) -> [u8; 16] {
    family[7] = (family[7] & 0x0f) | 0x80;
    family[8] = (family[8] & 0x3f) | 0x80;
    family
}
