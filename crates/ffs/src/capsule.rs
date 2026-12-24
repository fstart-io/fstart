//! fstart's vendor FMP certificate. The signed slot Root selects the RO key.

/// EFI GUID 0804e27d-0b55-4eac-9536-2d0dd7d9b38d in wire order. The
/// certificate data is the 96-byte P-384 signature (big-endian r || s).
pub const P384_CERT_TYPE: [u8; 16] = [
    0x7d, 0xe2, 0x04, 0x08, 0x55, 0x0b, 0xac, 0x4e, 0x95, 0x36, 0x2d, 0x0d, 0xd7, 0xd9, 0xb3, 0x8d,
];

/// Only the RO-selected destination can be named in an update.
pub const RW_SLOT: &str = "RW_SLOT";

/// Use the signed image family as the ESRT identity, not a Rust type name.
/// Set the UUIDv8 version and RFC variant in EFI byte order.
pub const fn firmware_class(mut family: [u8; 16]) -> [u8; 16] {
    family[7] = (family[7] & 0x0f) | 0x80;
    family[8] = (family[8] & 0x3f) | 0x80;
    family
}
