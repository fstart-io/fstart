// SPDX-License-Identifier: MIT OR Apache-2.0
//! TSEG SMRAM control for Alder Lake / Raptor Lake.
//!
//! FSP-M places TSEG between `TSEGMB` and `BGSM`; the processor SMRRs hide it
//! from non-SMM accesses once the SMM installer programs and locks them.

use super::{AlderLake, FspRevision};
use fstart_arch::x86::cpu::intel::smm::SmramControl;

impl<R: FspRevision> SmramControl for AlderLake<R> {
    fn tseg(&self) -> Option<(u64, u32)> {
        AlderLake::tseg(self).map(|(base, size)| (u64::from(base), size))
    }

    fn smram_open(&self) -> bool {
        AlderLake::tseg(self).is_some()
    }

    fn smram_close(&self) {}

    fn smram_lock(&self) -> bool {
        self.verify_tseg_locked()
            && AlderLake::tseg(self).is_some_and(|(base, size)| {
                // SAFETY: `tseg()` comes from locked `TSEGMB`/`BGSM` registers.
                unsafe { crate::verify_smrr_locked_reads(u64::from(base), size) }
            })
    }
}
