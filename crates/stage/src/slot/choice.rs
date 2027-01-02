// SPDX-License-Identifier: MIT OR Apache-2.0
//! Which slot RO starts.
//!
//! 1. A slot that is not confirmed, if it has a try left and is not older than
//!    the confirmed one. Of two, the newer.
//! 2. The slot that was confirmed last.
//! 3. The other one, if it is confirmed too.
//! 4. None: RO runs itself.
//!
//! Slot A wins a tie.

use super::RwSlot;

/// A slot with a valid root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Candidate {
    pub fw_version: u32,
    pub security_version: u64,
    /// The counter of its mark, if it is confirmed.
    pub mark: Option<u32>,
    /// Tries left. A confirmed slot needs none.
    pub tries: u8,
}

pub(super) type Candidates = [Option<Candidate>; 2];

impl Candidate {
    fn release(&self) -> (u32, u64) {
        (self.fw_version, self.security_version)
    }

    fn is_older_than(&self, other: &Self) -> bool {
        self.fw_version < other.fw_version || self.security_version < other.security_version
    }
}

/// The slot with the highest `key`.
fn highest<K: Ord>(
    slots: &Candidates,
    key: impl Fn(&Candidate) -> Option<K>,
) -> Option<(RwSlot, Candidate)> {
    let [a, b] = slots.map(|slot| slot.and_then(|slot| Some((key(&slot)?, slot))));
    match (a, b) {
        (Some((a, _)), Some((b, slot))) if b > a => Some((RwSlot::B, slot)),
        (None, Some((_, slot))) => Some((RwSlot::B, slot)),
        (a, _) => a.map(|(_, slot)| (RwSlot::A, slot)),
    }
}

fn last_confirmed(slots: &Candidates) -> Option<(RwSlot, Candidate)> {
    highest(slots, |slot| slot.mark)
}

fn next(slots: &Candidates) -> Option<RwSlot> {
    let confirmed = last_confirmed(slots);
    let trial = highest(slots, |slot| {
        let older = confirmed.is_some_and(|(_, confirmed)| slot.is_older_than(&confirmed));
        (slot.mark.is_none() && slot.tries > 0 && !older).then(|| slot.release())
    });
    trial.or(confirmed).map(|(slot, _)| slot)
}

/// Load the slot to start, and take its try if it is not confirmed. If it does
/// not load, it is out, without losing a try. If the try can't be taken, it has
/// none. Then RO chooses again.
///
/// `slots` is what RO knows in the end. `None`: RO runs itself.
pub(super) fn start<S>(
    slots: &mut Candidates,
    mut load: impl FnMut(RwSlot) -> Option<S>,
    mut take: impl FnMut(RwSlot) -> bool,
) -> Option<(RwSlot, S)> {
    while let Some(slot) = next(slots) {
        let entry = &mut slots[slot.index()];
        let (Some(found), Some(stage)) = (entry.as_mut(), load(slot)) else {
            *entry = None;
            continue;
        };
        if found.mark.is_some() {
            return Some((slot, stage));
        }
        if take(slot) {
            found.tries -= 1;
            return Some((slot, stage));
        }
        found.tries = 0;
    }
    None
}

/// The slot an update from RO replaces: one that can't start, else the older.
pub(super) fn replace(slots: &Candidates, has_b: bool) -> RwSlot {
    let [a, b] = slots.map(|slot| slot.map(|slot| slot.release()));
    if has_b && b < a { RwSlot::B } else { RwSlot::A }
}

/// The same confirmed release decides both the slot we spare and the
/// minimum release we accept. An automatic recovery has no such release.
pub(super) struct Recovery {
    pub reason: super::RecoveryReason,
    pub retained: Option<Candidate>,
}

pub(super) fn recovery(
    slots: &Candidates,
    layout: Option<super::SlotLayout>,
    requested: bool,
) -> Recovery {
    use super::RecoveryReason;
    let Some(layout) = layout else {
        return Recovery {
            reason: RecoveryReason::InvalidLayout,
            retained: None,
        };
    };
    if !requested {
        return Recovery {
            reason: RecoveryReason::NoValidRwSlot {
                replace: replace(slots, layout.is_ab()),
            },
            retained: None,
        };
    }
    let keep = last_confirmed(slots);
    let replace = match keep {
        Some((RwSlot::A, _)) if layout.is_ab() => RwSlot::B,
        Some(_) => RwSlot::A,
        None => replace(slots, layout.is_ab()),
    };
    Recovery {
        reason: RecoveryReason::Requested { replace },
        retained: keep.map(|(_, release)| release),
    }
}

/// A slot in the log line about the choice.
pub(super) enum Shown {
    /// The layout has no such slot.
    Absent,
    Slot(Option<Candidate>),
}

impl ufmt::uDisplay for Shown {
    fn fmt<W: ufmt::uWrite + ?Sized>(
        &self,
        f: &mut ufmt::Formatter<'_, W>,
    ) -> Result<(), W::Error> {
        let slot = match self {
            Self::Absent => return f.write_str("no slot"),
            Self::Slot(None) => return f.write_str("can't start"),
            Self::Slot(Some(slot)) => slot,
        };
        ufmt::uwrite!(f, "fw={}", slot.fw_version)?;
        // Built without `--fw-version`: older than every numbered release.
        if slot.fw_version == 0 {
            f.write_str(" (unnumbered)")?;
        }
        ufmt::uwrite!(f, " sec={}", slot.security_version)?;
        match slot.mark {
            Some(counter) => ufmt::uwrite!(f, ", confirmed ({})", counter),
            None => ufmt::uwrite!(f, ", not confirmed, tries left: {}", slot.tries),
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    fn any_candidate() -> Option<Candidate> {
        kani::any::<bool>().then(|| Candidate {
            fw_version: kani::any(),
            security_version: kani::any(),
            mark: kani::any(),
            tries: kani::any(),
        })
    }

    /// Whatever the slots hold, load and CMOS do: RO starts a slot with a valid
    /// root that it loaded last, or itself. A slot that is not confirmed had a
    /// try, which was taken after that load. No other try was taken.
    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_only_a_valid_slot_starts_and_an_unconfirmed_one_with_a_try() {
        let before = [any_candidate(), any_candidate()];
        let mut slots = before;
        // The last slot loaded, and the one whose try was taken since.
        let loaded = core::cell::Cell::new(None);
        let taken = core::cell::Cell::new(None);
        let started = start(
            &mut slots,
            |slot| {
                assert!(taken.get().is_none());
                let ok: bool = kani::any();
                loaded.set(ok.then_some(slot));
                ok.then_some(slot)
            },
            |slot| {
                assert!(loaded.get() == Some(slot));
                let ok: bool = kani::any();
                taken.set(ok.then_some(slot));
                ok
            },
        );
        match started {
            Some((slot, stage)) => {
                let found = before[slot.index()].expect("a slot with a valid root");
                assert!(stage == slot && loaded.get() == Some(slot));
                if found.mark.is_none() {
                    assert!(found.tries > 0 && taken.get() == Some(slot));
                    kani::cover!(true, "a slot on trial");
                } else {
                    assert!(taken.get().is_none());
                    kani::cover!(slot == RwSlot::A, "slot A confirmed");
                    kani::cover!(slot == RwSlot::B, "slot B confirmed");
                }
            }
            None => {
                assert!(taken.get().is_none());
                kani::cover!(before[0].is_some(), "RO beside a valid slot");
            }
        }
    }
}

#[cfg(test)]
#[path = "choice_tests.rs"]
mod tests;
