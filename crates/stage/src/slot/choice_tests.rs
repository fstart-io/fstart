// SPDX-License-Identifier: MIT OR Apache-2.0
//! The table of RO's choice, row by row.

use super::*;
use RwSlot::{A, B};
use std::{string::String, vec, vec::Vec};

const fn slot(fw_version: u32, mark: Option<u32>, tries: u8) -> Option<Candidate> {
    Some(Candidate {
        fw_version,
        security_version: 1,
        mark,
        tries,
    })
}

/// Not confirmed, with tries.
const fn new(fw_version: u32) -> Option<Candidate> {
    slot(fw_version, None, 3)
}

/// Not confirmed, without a try.
const fn failed(fw_version: u32) -> Option<Candidate> {
    slot(fw_version, None, 0)
}

const fn confirmed(fw_version: u32, counter: u32) -> Option<Candidate> {
    slot(fw_version, Some(counter), 0)
}

fn secure(security_version: u64, slot: Option<Candidate>) -> Option<Candidate> {
    Some(Candidate {
        security_version,
        ..slot?
    })
}

/// The slots RO loads, if none of them loads: each once, in its order.
fn order(mut slots: Candidates) -> Vec<RwSlot> {
    let mut order = Vec::new();
    let load = |slot| -> Option<()> {
        order.push(slot);
        None
    };
    assert!(start(&mut slots, load, |_| panic!("a try for a failed load")).is_none());
    // What is left has no try.
    assert!(
        slots
            .iter()
            .flatten()
            .all(|slot| slot.mark.is_none() && slot.tries == 0)
    );
    order
}

#[test]
fn the_table() {
    // Slot A, slot B, and the order of the starts.
    for (a, b, expected) in [
        (None, None, vec![]),
        // One slot, or RO/A.
        (new(1), None, vec![A]),
        (confirmed(1, 1), None, vec![A]),
        // Two that are not confirmed: the newer, then the older.
        (new(1), new(2), vec![B, A]),
        (new(1), secure(2, new(1)), vec![B, A]),
        (new(1), new(1), vec![A, B]),
        (new(1), failed(2), vec![A]),
        (failed(1), new(2), vec![B]),
        (failed(1), failed(2), vec![]),
        // An update.
        (confirmed(1, 1), new(2), vec![B, A]),
        (confirmed(1, 1), new(1), vec![B, A]),
        (confirmed(1, 1), failed(2), vec![A]),
        (secure(1, confirmed(1, 1)), secure(2, new(1)), vec![B, A]),
        // An older one waits until the confirmed one is gone.
        (confirmed(2, 1), new(1), vec![A, B]),
        (confirmed(2, 1), new(0), vec![A, B]),
        (secure(2, confirmed(1, 1)), secure(1, new(2)), vec![A, B]),
        (confirmed(2, 1), failed(1), vec![A]),
        // Versions in opposite directions: older than a confirmed slot if either
        // is lower. Of two new ones the firmware version decides.
        (secure(1, confirmed(2, 1)), secure(2, new(1)), vec![A, B]),
        (secure(1, new(2)), secure(2, new(1)), vec![A, B]),
        // The last try.
        (confirmed(1, 1), slot(2, None, 1), vec![B, A]),
        (slot(1, None, 1), failed(2), vec![A]),
        // Two confirmed ones: the last, whatever its version.
        (confirmed(1, 2), confirmed(2, 1), vec![A, B]),
        (confirmed(2, 1), confirmed(1, 2), vec![B, A]),
        (secure(2, confirmed(2, 2)), confirmed(1, 1), vec![A, B]),
        (confirmed(1, 1), confirmed(1, 1), vec![A, B]),
        (confirmed(1, 1), confirmed(2, 1), vec![A, B]),
    ] {
        assert_eq!(order([a, b]), expected, "{a:?} {b:?}");
        // The slots are alike, but for ties.
        let tie = |a: Candidate, b: Candidate| {
            if a.mark.is_some() || b.mark.is_some() {
                a.mark == b.mark
            } else {
                a.release() == b.release() && (a.tries > 0) == (b.tries > 0)
            }
        };
        if !a.zip(b).is_some_and(|(a, b)| tie(a, b)) {
            let swapped: Vec<_> = (expected.iter())
                .map(|&slot| if slot == A { B } else { A })
                .collect();
            assert_eq!(order([b, a]), swapped, "{b:?} {a:?}");
        }
    }
}

#[test]
fn a_try_is_taken_only_for_a_loaded_slot_that_is_not_confirmed() {
    let run = |mut slots: Candidates, loads: [bool; 2], counts: bool| {
        let mut taken = Vec::new();
        let started = start(
            &mut slots,
            |slot| loads[slot.index()].then_some(()),
            |slot| {
                taken.push(slot);
                counts
            },
        );
        (started.map(|(slot, ())| slot), taken, slots)
    };
    let update = [confirmed(1, 1), new(2)];
    let (started, taken, after) = run(update, [true; 2], true);
    assert_eq!((started, taken), (Some(B), vec![B]));
    assert_eq!(after, [confirmed(1, 1), slot(2, None, 2)]);
    let (started, _, after) = run([confirmed(1, 1), slot(2, None, 1)], [true; 2], true);
    assert_eq!((started, after[1]), (Some(B), failed(2)));
    // A damaged image does not cost one.
    let (started, taken, after) = run(update, [true, false], true);
    assert_eq!((started, taken), (Some(A), vec![]));
    assert_eq!(after, [confirmed(1, 1), None]);
    // CMOS that does not keep the count.
    let (started, taken, after) = run(update, [true; 2], false);
    assert_eq!((started, taken), (Some(A), vec![B]));
    assert_eq!(after, [confirmed(1, 1), failed(2)]);
    let (started, taken, _) = run([new(1), new(2)], [true; 2], false);
    assert_eq!((started, taken), (None, vec![B, A]));
}

#[test]
fn an_update_from_ro_replaces_a_bad_slot_first_and_then_the_older() {
    for (a, b, slot) in [
        (None, None, A),
        (None, failed(1), A),
        (failed(1), None, B),
        (failed(1), failed(2), A),
        (failed(2), failed(1), B),
        (failed(1), failed(1), A),
    ] {
        assert_eq!(replace(&[a, b], true), slot, "{a:?} {b:?}");
        assert_eq!(replace(&[a, None], false), A);
    }
}

#[test]
fn the_log_says_why() {
    struct Line(String);
    impl ufmt::uWrite for Line {
        type Error = core::convert::Infallible;
        fn write_str(&mut self, text: &str) -> Result<(), Self::Error> {
            self.0.push_str(text);
            Ok(())
        }
    }
    let show = |shown: Shown| {
        let mut line = Line(String::new());
        let Ok(()) = ufmt::uwrite!(line, "{}", shown);
        line.0
    };
    assert_eq!(
        show(Shown::Slot(confirmed(7, 2))),
        "fw=7 sec=1, confirmed (2)"
    );
    assert_eq!(
        show(Shown::Slot(failed(0))),
        "fw=0 (unnumbered) sec=1, not confirmed, tries left: 0"
    );
    assert_eq!(show(Shown::Slot(None)), "can't start");
    assert_eq!(show(Shown::Absent), "no slot");
}
