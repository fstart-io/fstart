// SPDX-License-Identifier: MIT OR Apache-2.0
//! AMD mobile power policy in ACPI. The board supplies its profile package
//! and opts into the PMF slider interface independently of the EC transport.
extern crate alloc;
use alloc::{vec, vec::Vec};
use fstart_acpi::{
    Aml, AmlError, acpi_dsl,
    aml::{Arg, BufferData, Equal, If, Method, Name, PackageBuilder, Return},
    aml_linker::device_vec,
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

/// AMD Platform Management Framework (`\_SB.PMF`, `AMDI0102`) matching the
/// Framework 16 4.05 firmware (`CPMPMF` + `$AE0`): `APMF` advertises
/// `notif_mask = 0x1c`, `funcs_mask = 0x80` (slider event notification),
/// `notify = 0x81`, and a 60 s heartbeat, leaving static thermal/power
/// limits to the EC's `_Q39` / `\_SB.ALIB` path.
pub fn pmf(heartbeat_seconds: u32) -> Result<Vec<u8>, AmlError> {
    let fn0: [u8; 12] = [
        0x0c, 0x00, // size = 12
        0x01, 0x00, // version = 1
        0x1c, 0x00, 0x00, 0x00, // notification_mask
        0x80, 0x00, 0x00, 0x00, // supported_functions (bit 7 = fn 8)
    ];
    let mut fn1: [u8; 15] = [
        0x0f, 0x00, // size = 15
        0x03, 0x00, 0x00, 0x00, // valid_mask
        0x01, 0x00, 0x00, 0x00, // flags (notify 0x81)
        0x00, // command_code
        0, 0, 0, 0, // heartbeat_int
    ];
    fn1[11..].copy_from_slice(&heartbeat_seconds.to_le_bytes());
    let mut fn2 = [0u8; 72];
    fn2[0] = 0x48;

    let mut body: Vec<u8> = acpi_dsl! {
        Name("_HID", "AMDI0102");
        Name("_UID", 0u8);
    }
    .into();
    let b0 = BufferData::new(fn0.to_vec());
    let b1 = BufferData::new(fn1.to_vec());
    let b2 = BufferData::new(fn2.to_vec());
    let b_empty = BufferData::new(vec![0u8]);
    let r0 = Return::new(&b0);
    let r1 = Return::new(&b1);
    let r2 = Return::new(&b2);
    let r8 = Return::new(&0u8);
    let r_def = Return::new(&b_empty);
    let c0 = Equal::new(&Arg(0), &0u8);
    let c1 = Equal::new(&Arg(0), &1u8);
    let c2 = Equal::new(&Arg(0), &2u8);
    let c8 = Equal::new(&Arg(0), &8u8);
    let i0 = If::new(&c0, vec![&r0]);
    let i1 = If::new(&c1, vec![&r1]);
    let i2 = If::new(&c2, vec![&r2]);
    let i8 = If::new(&c8, vec![&r8]);
    Method::new("APMF".into(), 2, true, vec![&i0, &i1, &i2, &i8, &r_def]).to_aml_bytes(&mut body);
    device_vec("PMF", &body)
}
