//! Measured boot: TPM handoff and S-CRTM self-measurement (PFP §3.3.4.1 / §10.2.5).

use crate::boot::{Event, InPlace, Measurement};
pub use fstart_tcg::Handoff;
pub use fstart_tcg::event;

pub fn handoff(kind: Handoff) {
    if fstart_tcg::handoff(kind).is_err() {
        refuse();
    }
}

pub fn check() {
    if fstart_tcg::check().is_err() {
        refuse();
    }
}

fn refuse() -> ! {
    fstart_log::error!("tcg: refusing to start the payload with an unprotected TPM");
    fstart_arch::halt()
}

/// The static root of trust measures itself (PFP §3.3.4.1, no H-CRTM): its
/// version, then the stage file `stage` it runs from as
/// `EV_S_CRTM_CONTENTS`. Measures nothing unless `fstart_tcg::start`
/// succeeded.
pub fn measure_srtm(version: &str, stage: &str) {
    if fstart_tcg::family().is_none() {
        return;
    }
    fstart_tcg::measure_crtm_version(version);
    if measure_stage_file(stage).is_none() {
        fstart_log::error!("tcg: cannot measure the stage file '{}'", stage);
        fstart_tcg::measurement_error();
    }
}

/// The stored bytes of the FFS file `name`, where the mounted boot media
/// maps them, as `EV_S_CRTM_CONTENTS` in PCR 0.
fn measure_stage_file(name: &str) -> Option<()> {
    let ffs = crate::ffs::mounted()?;
    let directory = ffs.directory().ok()?;
    let file = directory.find_file_by_name(name).ok()?;
    let [segment] = file.segments() else {
        return None;
    };
    let offset = u64::from(file.region_offset())
        .checked_add(u64::from(file.entry_offset()))?
        .checked_add(u64::from(segment.offset()))?;
    let bytes = InPlace::new(ffs.media(), offset, u64::from(segment.stored_size())).ok()?;
    let measurement = Measurement {
        log: &fstart_tcg::Tcg,
        event: Event {
            pcr: 0,
            kind: event::EV_S_CRTM_CONTENTS,
            description: file.name().ok()?,
            base: bytes.address(),
        },
    };
    bytes
        .check::<fstart_load::Sha256>(&segment.stored_digest())
        .ok()?
        .measure(&measurement);
    Some(())
}

pub const CRTM_VERSION: &str = concat!("fstart ", env!("CARGO_PKG_VERSION"));
