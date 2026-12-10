//! User options on the Intel CAR platforms (`fstart_options`). A board with
//! a flash variable store ([`BoardFacts::variable_storage`]) keeps them there,
//! as CrabEFI variables that its menu writes; any other board keeps them in
//! CMOS RAM, by key. Every stage reads them without allocating. The chipset drivers
//! declare their knobs ([`IntelNorthbridgeDriver::KNOBS`],
//! [`IntelSouthbridgeDriver::KNOBS`]); each stage applies them to its
//! drivers before their early init, so the bootblock (stolen memory, SATA
//! mode) and the ramstage (power after a failure, NMIs) agree.

use fstart_driver_intel::{IntelNorthbridgeDriver, IntelSouthbridgeDriver};
use fstart_options::cmos::{Cmos, Ram};
use fstart_options::varstore::VarstoreOptions;
use fstart_options::{Source, SourceError};

use crate::facts::{BoardFacts, IntelBoardFacts};

pub use crate::facts::OPTION_WINDOW as WINDOW;

/// CMOS RAM bank 0.
static RAM: fstart_driver_rtc::Cmos = fstart_driver_rtc::Cmos;

/// Where a board keeps its options.
pub enum Store {
    /// RTC RAM, in [`WINDOW`]: boards without a flash variable store.
    Cmos(Cmos<&'static (dyn Ram + Sync)>),
    /// The flash variable store, as the BIOS window maps it; `None` when
    /// the stage's layout does not place it, so the board's values boot.
    Flash(Option<VarstoreOptions<'static>>),
}

impl Source for Store {
    fn name(&self) -> &'static str {
        match self {
            Self::Cmos(cmos) => cmos.name(),
            Self::Flash(flash) => flash.name(),
        }
    }
    fn read(&self, key: &str) -> Result<Option<u32>, SourceError> {
        match self {
            Self::Cmos(cmos) => cmos.read(key),
            Self::Flash(flash) => flash.read(key),
        }
    }
}

/// The options of board `B`.
pub fn store<B: IntelBoardFacts>() -> Store {
    if B::FACTS.variable_storage {
        Store::Flash(varstore(&B::FACTS).map(VarstoreOptions::new))
    } else {
        Store::Cmos(cmos())
    }
}

/// The options in CMOS, for the payload's menu on a board without a flash
/// variable store.
pub fn cmos() -> Cmos<&'static (dyn Ram + Sync)> {
    Cmos::new(WINDOW, &RAM as &(dyn Ram + Sync))
}

/// The flash variable store as the stage's BIOS window maps it.
fn varstore(facts: &BoardFacts) -> Option<&'static [u8]> {
    use fstart_core::layout::RegionKind;
    let offset = u64::from(facts.varstore_offset()?);
    let size = crate::facts::VARSTORE_SIZE;
    let layout = fstart_stage::layout::current().ok()?;
    let firmware = layout.regions().find(|r| r.kind == RegionKind::Firmware)?;
    if offset + u64::from(size) > firmware.size {
        return None;
    }
    let base = usize::try_from(firmware.base + offset).ok()?;
    // SAFETY: the BIOS window stays mapped and readable for the whole boot,
    // and the store lies in it. Only CrabEFI writes it, after the stages
    // stopped reading.
    Some(unsafe { core::slice::from_raw_parts(base as *const u8, size as usize) })
}

/// The console level, then the chipset's options: what a stage does once
/// its console is up, before the chipset's early init. Allocates nothing.
pub fn chipset<N: IntelNorthbridgeDriver, S: IntelSouthbridgeDriver>(
    source: &impl Source,
    northbridge: &mut N,
    southbridge: &mut S,
) {
    use fstart_log::option::resolve;
    level(source);
    let mut options = northbridge.options();
    resolve(N::KNOBS, source, &mut options, |_| Ok(()));
    northbridge.set_options(options);
    let mut options = southbridge.options();
    resolve(S::KNOBS, source, &mut options, |_| Ok(()));
    southbridge.set_options(options);
}

/// The console level: the bootblock hands it to postcar.
fn level(source: &dyn Source) {
    let mut level = fstart_log::max_level();
    fstart_log::option::resolve(&fstart_log::option::KNOBS, source, &mut level, |_| Ok(()));
    // SAFETY: the BSP, before MP.
    unsafe { fstart_log::set_max_level(level) };
}

/// [`chipset`], keeping the outcomes in `report` for the payload's menu
/// (the ramstage).
#[cfg(feature = "ramstage")]
pub fn chipset_into<N: IntelNorthbridgeDriver, S: IntelSouthbridgeDriver>(
    source: &impl Source,
    northbridge: &mut N,
    southbridge: &mut S,
    report: &mut fstart_options::Report,
) {
    use fstart_log::option::resolve_into;
    let mut level = fstart_log::max_level();
    resolve_into(
        &fstart_log::option::KNOBS,
        source,
        &mut level,
        report,
        |_| Ok(()),
    );
    // SAFETY: the BSP, before MP.
    unsafe { fstart_log::set_max_level(level) };
    let mut options = northbridge.options();
    resolve_into(N::KNOBS, source, &mut options, report, |_| Ok(()));
    northbridge.set_options(options);
    let mut options = southbridge.options();
    resolve_into(S::KNOBS, source, &mut options, report, |_| Ok(()));
    southbridge.set_options(options);
}
