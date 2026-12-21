//! Inert inputs for emulation only. Never flash an image built with these.
use fstart_amdfw_format::{apcb::build, microcode};

pub fn empty_apcb(layout: build::V3Layout) -> Result<Vec<u8>, String> {
    let mut bytes = vec![0xff; 4096];
    build::write_override_apcb(&mut bytes, layout, 1, None, &[])
        .map_err(|e| format!("fixture APCB: {e:?}"))?;
    Ok(bytes)
}

pub fn inert_patch(equivalence_id: u16) -> Result<Vec<u8>, &'static str> {
    let size = microcode::patch_size(equivalence_id).ok_or("unknown test patch size")?;
    let mut dummy = vec![0; size];
    dummy[4] = 1; // Nonzero patch ID; the payload is intentionally all zero.
    dummy[0x18..0x1a].copy_from_slice(&equivalence_id.to_le_bytes());
    Ok(dummy)
}
