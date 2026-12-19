// SPDX-License-Identifier: MIT OR Apache-2.0
//! A display function's outputs and its panel's brightness levels for the
//! OS.
extern crate alloc;
use alloc::{vec, vec::Vec};
use fstart_acpi::{
    Aml, AmlError,
    aml::{Method, Name, PackageBuilder, Return},
    aml_linker::{device_vec, scope_vec},
};

/// For the display function at the ACPI path `gpu`: `_DOD` with the IDs
/// of its `outputs`, and the built-in panel `LCD_` at the output address
/// `panel` with its `_BCL`: the brightness on external power (`ac`) and on
/// battery (`dc`), then every one of the `levels` the panel takes, in
/// percent.
pub fn panel(
    gpu: &str,
    outputs: &[u32],
    panel: u32,
    ac: u8,
    dc: u8,
    levels: impl Iterator<Item = u8>,
) -> Result<Vec<u8>, AmlError> {
    let mut body = Vec::new();
    let mut dod = PackageBuilder::new();
    for id in outputs {
        dod.add_element(id);
    }
    let ret_dod = Return::new(&dod);
    Method::new("_DOD".into(), 0, false, vec![&ret_dod]).to_aml_bytes(&mut body);

    let mut bcl = PackageBuilder::new();
    for level in [ac, dc].into_iter().chain(levels) {
        bcl.add_element(&level);
    }
    let ret_bcl = Return::new(&bcl);
    let mut lcd = Vec::new();
    Name::new("_ADR".into(), &panel).to_aml_bytes(&mut lcd);
    Method::new("_BCL".into(), 0, false, vec![&ret_bcl]).to_aml_bytes(&mut lcd);
    body.extend(device_vec("LCD_", &lcd)?);

    scope_vec(gpu, &body)
}
