// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Phoenix die's (Phoenix, Phoenix2, Hawk Point) 3/3 record: the CCD
//! logical-to-physical map of one CCD (`MAX_CCDS_PER_DIE = 1`), one complex,
//! eight cores (openSIL `ApobInitPhx.c::ConvertSocCcdLogToPhysMap`).
//! The AP release addresses a thread by its logical complex and core
//! ([`crate::ccx::phx::launch_order`]).
use super::{Apob, ApobError, topology};

pub type CoreMap = topology::CoreMap<1, 1, 8>;

/// Logical numbers must be dense: they are the thread-enable bits.
pub fn core_map(apob: &Apob<'_>) -> Result<CoreMap, ApobError> {
    CoreMap::read(apob, 0, true)
}

/// Physical DIMM inventory from Phoenix's cached DDR5 SPD (`1/17`) and DMI
/// (`8/8`) APOB records.
#[cfg(feature = "smbios")]
pub fn dimms(
    apob: &Apob<'_>,
) -> Result<
    (
        heapless::Vec<super::smbios::Dimm, { super::ddr5::MAX_POSITIONS }>,
        bool,
    ),
    ApobError,
> {
    use super::ddr5::{inventory_from, read_all};
    let memory = read_all(apob)?;
    Ok((inventory_from(&memory)?, memory.ecc_capable))
}
