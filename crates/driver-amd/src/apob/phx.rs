// SPDX-License-Identifier: MIT OR Apache-2.0
//! Phoenix APOB 3/3 topology (1 CCD, 1 CCX, 8 cores).
use super::{Apob, ApobError, topology};

pub type CoreMap = topology::CoreMap<1, 1, 8>;

/// Logical numbers must be dense: they are the thread-enable bits.
pub fn core_map(apob: &Apob<'_>) -> Result<CoreMap, ApobError> {
    CoreMap::read(apob, 0, true)
}
