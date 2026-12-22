//! Kani proofs of the interval steps every PCI window list is made with.
//!
//! Bases, sizes, address spaces and the address looked at are any 64-bit
//! values; no length is bounded, because no list is involved: [`PciRoot::new`]
//! and the allocator's pools apply these steps range by range.
//! `docs/resources.md` says what follows from them and what does not.

use super::*;

/// A range [`PciRoot::new`] lets through: not empty, its end in `u64`.
fn any_range() -> PciWindow {
    let kind = if kani::any() {
        PciWindowKind::Io
    } else {
        PciWindowKind::Mmio
    };
    let (base, size): (u64, u64) = (kani::any(), kani::any());
    kani::assume(size != 0 && base.checked_add(size).is_some());
    PciWindow { kind, base, size }
}

/// Whether `range` holds `address`, in arithmetic that cannot wrap.
fn holds(range: &PciWindow, kind: PciWindowKind, address: u64) -> bool {
    range.kind == kind
        && range.base <= address
        && u128::from(address) < u128::from(range.base) + u128::from(range.size)
}

/// Taking a hole out of a range leaves each address of the range outside the
/// hole in one part, and no other address in any.
#[kani::proof]
fn verify_outside_is_exact_interval_difference() {
    let (range, hole): ((u64, u64), (u64, u64)) = (kani::any(), kani::any());
    kani::assume(range.0 < range.1 && hole.0 < hole.1);
    let address: u64 = kani::any();
    let within = |(base, end): (u64, u64)| base <= address && address < end;
    let [below, above] = window::outside(range, hole);
    assert_eq!(
        usize::from(within(below)) + usize::from(within(above)),
        usize::from(within(range) && !within(hole))
    );
}

/// Ranges that touch merge into one with their addresses and no other;
/// ranges that do not share none.
#[kani::proof]
fn verify_joining_ranges_is_exact_union() {
    let (a, b) = (any_range(), any_range());
    let (kind, address) = (any_range().kind, kani::any());
    let (in_a, in_b) = (holds(&a, kind, address), holds(&b, kind, address));
    if touches(&a, &b) {
        assert_eq!(holds(&hull(&a, &b), kind, address), in_a || in_b);
    } else {
        assert!(!(in_a && in_b));
    }
}
