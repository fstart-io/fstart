// SPDX-License-Identifier: MIT OR Apache-2.0
//! TSEG. The FSP places it; the SMRRs of the processors, which the
//! SMM installer programs, hide it from everything but SMM.

use super::{Generation, XeonSp};
use fstart_arch::x86::cpu::intel::smm::SmramControl;

impl<G: Generation> XeonSp<G> {
    /// The bus of each socket's Ubox, which holds the locks on SMM: the first
    /// of its first stack.
    pub fn ubox_buses(&self) -> impl Iterator<Item = u8> {
        (self.stacks().iter())
            .filter(|stack| stack.index == 0)
            .map(|stack| stack.first_bus)
    }
}

impl<G: Generation> SmramControl for XeonSp<G> {
    fn tseg(&self) -> Option<(u64, u32)> {
        XeonSp::tseg(self).map(|(base, size)| (base.into(), size))
    }

    /// TSEG has no gate of its own: it is open until the SMRRs cover it.
    fn smram_open(&self) -> bool {
        XeonSp::tseg(self).is_some()
    }

    fn smram_close(&self) {}

    /// Behind the SMRRs, TSEG reads as all ones outside SMM.
    fn smram_lock(&self) -> bool {
        XeonSp::tseg(self).is_some_and(|(base, size)| {
            // SAFETY: `tseg()` reports the platform's live TSEG reservation.
            unsafe { crate::verify_smrr_locked_reads(u64::from(base), size) }
        })
    }
}
