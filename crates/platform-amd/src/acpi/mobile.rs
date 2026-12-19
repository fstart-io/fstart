// SPDX-License-Identifier: MIT OR Apache-2.0
//! AMD mobile power policy in ACPI, from the profile package the board
//! supplies.
extern crate alloc;
use alloc::vec::Vec;
use fstart_acpi::{
    Aml, AmlError, acpi_dsl,
    aml::{BufferData, Name, PackageBuilder},
};

/// Methods in `\_SB` for AC changes and skin temperature profile selection.
/// Each ALIB(0x0C) buffer starts with a length, then (id, value) pairs.
pub fn power<const N: usize>(
    ids: &[u8; N],
    profiles: &[[u32; N]],
    index: &[u8],
) -> Result<Vec<u8>, AmlError> {
    let stt_count = u64::from(u8::try_from(index.len()).map_err(|_| AmlError::InvalidOperand)?);
    let length = u16::try_from(2 + N * 5).map_err(|_| AmlError::InvalidOperand)?;
    let mut pkg = PackageBuilder::new();
    for &pi in index {
        let row = profiles
            .get(usize::from(pi))
            .ok_or(AmlError::InvalidOperand)?;
        let mut buf = Vec::with_capacity(length.into());
        buf.extend_from_slice(&length.to_le_bytes());
        for (&id, &val) in ids.iter().zip(row) {
            buf.push(id);
            buf.extend_from_slice(&val.to_le_bytes());
        }
        pkg.add_element(&BufferData::new(buf));
    }
    let mut body = Vec::new();
    Name::new("STTC".into(), &pkg).to_aml_bytes(&mut body);
    acpi_dsl! {
        Name("ALBA", Buffer(0x03u8, 0x00u8, 0x00u8));
        Name("ALBD", Buffer(0x03u8, 0x00u8, 0x01u8));
        Method("ACDC", 1, Serialized) {
            If (Arg0) { ALIB(1u32, ALBA); } Else { ALIB(1u32, ALBD); }
        }
        Method("STTP", 1, Serialized) {
            If (Arg0 < #{byte stt_count}) {
                ALIB(0x0cu32, DeRefOf(Index(STTC, Arg0)));
            }
        }
    }
    .emit(&mut body)?;
    Ok(body)
}
