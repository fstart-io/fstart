// SPDX-License-Identifier: MIT OR Apache-2.0
//! Memory context restore: the ABL skips DRAM training when the flash
//! holds the APOB of a boot that trained the same memory (BIOS directory
//! entry 0x63, the APOB NV). Neither the PSP nor the ABL writes that
//! copy: x86 does, from the APOB in DRAM, and signs the boot off in CMOS
//! ([`crate::fch::rtc::MemoryContext`]).
//!
//! Siena V2.00 AmdPspDxeV2Rs (`bceee1f2`, decompiler-only). Its notify
//! `0x1cd4` reads 7/3's `+0x64` ("Memory Context Restore requested"). If
//! set, and the ABL's event log has no fatal memory event (`0x134c`,
//! [`super::event::Event::fails_memory`]), it compares the HMACs of the
//! trained entries in DRAM and in flash (`0x11fc`), writes the DRAM APOB
//! over the flash entry if one differs (`0x142c`: the header's size, from
//! the start of the entry) and signs off (`0x67fc`); with such an event it
//! discards the context (`0x684c`). Genoa's (S4056 V241, the same module)
//! and Turin's (AmdPspDxeV2Brh `8fdb0b2d`, `0x1b3c` and the table at
//! `0xa270`) are the same, table included.
use super::{Apob, ApobError, group};

/// 7/3, the ABL's general configuration.
const CONFIGURATION: u32 = 3;
/// 7/3 `+0x64`: the ABL restores the memory context if x86 saves it.
const RESTORE: usize = 0x64;

/// The entries whose HMACs say whether the flash copy is this boot's
/// training: `(group, first type, types)` (the table at `0x8fa0`).
const TRAINED: [(u32, u32, u32); 11] = [
    (group::MEMORY, 0x02, 1),
    (group::GENERAL, 0x03, 1),
    (group::MEMORY, 0x1b, 1),
    (group::GENERAL, 0x04, 1),
    (group::MEMORY, 0x46, 12),
    (group::MEMORY, 0x1e, 10),
    (group::MEMORY, 0x5a, 12),
    (group::MEMORY, 0x12, 1),
    (group::MEMORY, 0x10, 1),
    (group::GENERAL, 0x1a, 1),
    (group::MEMORY, 0x16, 1),
];

/// Whether the ABL asks x86 to keep the memory context (the APCB's
/// `MemRestoreControl`).
pub fn requested(apob: &Apob<'_>) -> Result<bool, ApobError> {
    Ok(apob.find(group::GENERAL, CONFIGURATION, 0)?.byte(RESTORE)? != 0)
}

/// The HMACs of the `(group, kind)` entries, in order.
fn hmacs<'a>(
    apob: &Apob<'a>,
    group: u32,
    kind: u32,
) -> impl Iterator<Item = Option<&'a [u8; 32]>> + use<'a> {
    apob.find_all(group, kind)
        .map(|entry| entry.ok().map(|entry| entry.hmac()))
}

/// The first trained `(group, kind)` whose HMACs differ between `apob` and
/// `saved`, or `None` when `saved` holds the training of `apob`.
pub fn first_mismatch(apob: &Apob<'_>, saved: &Apob<'_>) -> Option<(u32, u32)> {
    TRAINED
        .iter()
        .flat_map(|&(group, first, types)| (first..first + types).map(move |kind| (group, kind)))
        .find(|&(group, kind)| {
            hmacs(apob, group, kind).next().is_some()
                && !hmacs(apob, group, kind).eq(hmacs(saved, group, kind))
        })
}

/// Whether `saved`, the flash copy, holds the training of `apob`: every
/// trained type `apob` has entries of has as many in `saved`, with the
/// same HMACs.
pub fn current(apob: &Apob<'_>, saved: &Apob<'_>) -> bool {
    first_mismatch(apob, saved).is_none()
}

#[cfg(test)]
mod tests {
    use super::super::build::{Body, Builder};
    use super::*;
    use crate::psp::Variant;

    #[test]
    fn request_is_the_configuration_byte() {
        for restore in [0, 1] {
            let body = Body::default().at(RESTORE, &[restore]);
            let bytes = Builder::new(5)
                .entry(group::GENERAL, CONFIGURATION, 0, &body.0)
                .build();
            let apob = Apob::new(&bytes, Variant::Gn).unwrap();
            assert_eq!(requested(&apob), Ok(restore != 0));
        }
        let bytes = Builder::new(5).entry(group::GENERAL, 6, 0, &[]).build();
        assert!(requested(&Apob::new(&bytes, Variant::Gn).unwrap()).is_err());
    }

    /// Empty entries of `(group, kind)` with the HMAC filled with the
    /// third value.
    fn apob(entries: &[(u32, u32, u8)]) -> Vec<u8> {
        let mut bytes = entries
            .iter()
            .zip(0..)
            .fold(Builder::new(5), |builder, (&(group, kind, _), instance)| {
                builder.entry(group, kind, instance, &[])
            })
            .build();
        for (index, &(_, _, hmac)) in entries.iter().enumerate() {
            bytes[0x10 + index * 0x30 + 0x10..][..32].fill(hmac);
        }
        bytes
    }

    #[test]
    fn the_copy_is_current_by_the_hmacs_of_the_trained_entries() {
        let current = |apob: &[u8], saved: &[u8]| {
            super::current(
                &Apob::new(apob, Variant::Gn).unwrap(),
                &Apob::new(saved, Variant::Gn).unwrap(),
            )
        };
        let (memory, general) = (group::MEMORY, group::GENERAL);
        let trained = apob(&[(memory, 0x46, 1), (memory, 0x46, 2), (general, 6, 3)]);
        // The event log (7/6) is not training.
        let events = apob(&[(memory, 0x46, 1), (memory, 0x46, 2), (general, 6, 4)]);
        assert!(current(&trained, &events));
        let retrained = apob(&[(memory, 0x46, 1), (memory, 0x46, 5), (general, 6, 3)]);
        assert!(!current(&trained, &retrained));
        // An entry the copy lacks, one only the copy has, and a type the
        // boot has none of.
        let one = apob(&[(memory, 0x46, 1), (general, 6, 3)]);
        assert!(!current(&trained, &one));
        assert!(!current(&one, &trained));
        let none = apob(&[(general, 6, 3)]);
        assert!(!current(&trained, &none));
        assert!(current(&none, &trained));
    }
}
