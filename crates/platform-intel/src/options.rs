//! CMOS-backed user options read without allocation before chipset init.

use fstart_driver_intel::{IntelNorthbridgeDriver, IntelSouthbridgeDriver};
use fstart_options::Source;
use fstart_options::cmos::{Cmos, Ram};

pub use crate::facts::OPTION_WINDOW as WINDOW;

static RAM: fstart_driver_rtc::Cmos = fstart_driver_rtc::Cmos;

pub fn store() -> Cmos<&'static (dyn Ram + Sync)> {
    Cmos::new(WINDOW, &RAM as &(dyn Ram + Sync))
}

pub fn chipset<N: IntelNorthbridgeDriver, S: IntelSouthbridgeDriver>(
    northbridge: &mut N,
    southbridge: &mut S,
) {
    use fstart_log::option::resolve;
    let source = store();
    level(&source);
    let mut options = northbridge.options();
    resolve(N::KNOBS, &source, &mut options, |_| Ok(()));
    northbridge.set_options(options);
    let mut options = southbridge.options();
    resolve(S::KNOBS, &source, &mut options, |_| Ok(()));
    southbridge.set_options(options);
}

fn level(source: &dyn Source) {
    let mut level = fstart_log::max_level();
    fstart_log::option::resolve(&fstart_log::option::KNOBS, source, &mut level, |_| Ok(()));
    // SAFETY: the BSP, before MP.
    unsafe { fstart_log::set_max_level(level) };
}

/// [`chipset`], keeping the outcomes in `report` for the payload's menu
/// (the ramstage).
#[cfg(feature = "bundle")]
pub fn chipset_into<N: IntelNorthbridgeDriver, S: IntelSouthbridgeDriver>(
    northbridge: &mut N,
    southbridge: &mut S,
    report: &mut fstart_options::Report,
) {
    use fstart_log::option::resolve_into;
    let source = store();
    let mut level = fstart_log::max_level();
    resolve_into(
        &fstart_log::option::KNOBS,
        &source,
        &mut level,
        report,
        |_| Ok(()),
    );
    // SAFETY: the BSP, before MP.
    unsafe { fstart_log::set_max_level(level) };
    let mut options = northbridge.options();
    resolve_into(N::KNOBS, &source, &mut options, report, |_| Ok(()));
    northbridge.set_options(options);
    let mut options = southbridge.options();
    resolve_into(S::KNOBS, &source, &mut options, report, |_| Ok(()));
    southbridge.set_options(options);
}
