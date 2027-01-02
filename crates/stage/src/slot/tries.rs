// SPDX-License-Identifier: MIT OR Apache-2.0
//! How often RO may still try a slot that is not confirmed, in the last eight
//! bytes of CMOS bank 0.
//!
//! Each slot's count names its image. Without a valid record no slot has a
//! try, so a lost battery leads to the confirmed slot and never to more tries.
//! Ring 0 can write CMOS: this limits a broken image, not an attacker.

use super::RwSlot;
use fstart_ffs::slot_state::{DEFAULT_TRIAL_ATTEMPTS, crc32c};
pub use fstart_options::cmos::Ram;
use fstart_options::cmos::SLOT_TRIES;
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

#[derive(Clone, Copy, PartialEq, Eq, FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned)]
#[repr(C)]
struct Count {
    /// The start of the SHA-256 of the image's root. One new image in 65536
    /// has the name of the last, and gets what that had left.
    image: [u8; 2],
    left: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned)]
#[repr(C)]
struct Record {
    slots: [Count; 2],
    /// The low half of the CRC32C of `slots`.
    checksum: [u8; 2],
}

const SIZE: usize = core::mem::size_of::<Record>();
const _: () = assert!(SLOT_TRIES as usize + SIZE == 0x80);

fn checksum(slots: &[Count; 2]) -> [u8; 2] {
    let [low, high, ..] = crc32c(slots.as_bytes()).to_le_bytes();
    [low, high]
}

fn load(ram: &(impl Ram + ?Sized)) -> Option<Record> {
    let mut bytes = [0; SIZE];
    for (at, byte) in (SLOT_TRIES..).zip(&mut bytes) {
        *byte = ram.read(at);
    }
    Record::read_from_bytes(&bytes)
        .ok()
        .filter(|record| record.checksum == checksum(&record.slots))
}

/// Whether CMOS now holds `slots`.
fn store(ram: &(impl Ram + ?Sized), slots: [Count; 2]) -> bool {
    let checksum = checksum(&slots);
    let record = Record { slots, checksum };
    for (at, byte) in (SLOT_TRIES..).zip(record.as_bytes()) {
        ram.write(at, *byte);
    }
    load(ram) == Some(record)
}

/// The tries left for the image with this root in `slot`. A count for another
/// image does not apply: a new one has them all.
pub fn left(ram: &(impl Ram + ?Sized), slot: RwSlot, root_digest: &[u8; 32]) -> u8 {
    match load(ram).map(|record| record.slots[slot.index()]) {
        None => 0,
        Some(count) if root_digest.starts_with(&count.image) => {
            count.left.min(DEFAULT_TRIAL_ATTEMPTS)
        }
        Some(_) => DEFAULT_TRIAL_ATTEMPTS,
    }
}

/// Take one try of that image. RO starts it only if this returns true: there
/// was one, and CMOS reads back as written.
#[must_use]
pub fn take(ram: &(impl Ram + ?Sized), slot: RwSlot, root_digest: &[u8; 32]) -> bool {
    let (Some(left), Some(mut record)) = (left(ram, slot, root_digest).checked_sub(1), load(ram))
    else {
        return false;
    };
    let image = [root_digest[0], root_digest[1]];
    record.slots[slot.index()] = Count { image, left };
    store(ram, record.slots)
}

/// Start a new record if there is no valid one: every image has all its tries.
/// Only for a boot that does not need a try.
pub fn restore(ram: &(impl Ram + ?Sized)) {
    if load(ram).is_none() {
        let count = Count {
            image: [0; 2],
            left: DEFAULT_TRIAL_ATTEMPTS,
        };
        store(ram, [count; 2]);
    }
}

/// Give the image with this root all its tries, also if it had used them up.
/// For an update, while `slot` has no valid root.
#[must_use]
pub fn renew(ram: &(impl Ram + ?Sized), slot: RwSlot, root_digest: &[u8; 32]) -> bool {
    restore(ram);
    let Some(mut record) = load(ram) else {
        return false;
    };
    record.slots[slot.index()] = Count {
        image: [root_digest[0], root_digest[1]],
        left: DEFAULT_TRIAL_ATTEMPTS,
    };
    store(ram, record.slots)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::RefCell;

    struct Bank(RefCell<[u8; 128]>);
    impl Ram for Bank {
        fn read(&self, index: u8) -> u8 {
            self.0.borrow()[usize::from(index)]
        }
        fn write(&self, index: u8, value: u8) {
            self.0.borrow_mut()[usize::from(index)] = value;
        }
    }

    /// CMOS that keeps what it has.
    struct Stuck(Bank);
    impl Ram for Stuck {
        fn read(&self, index: u8) -> u8 {
            self.0.read(index)
        }
        fn write(&self, _: u8, _: u8) {}
    }

    const OLD: [u8; 32] = [0x11; 32];
    const NEW: [u8; 32] = [0x22; 32];

    fn bank() -> Bank {
        let bank = Bank(RefCell::new([0x5a; 128]));
        restore(&bank);
        bank
    }

    #[test]
    fn an_image_has_its_tries_and_no_more() {
        let bank = bank();
        for left_after in (0..DEFAULT_TRIAL_ATTEMPTS).rev() {
            assert!(take(&bank, RwSlot::B, &NEW));
            assert_eq!(left(&bank, RwSlot::B, &NEW), left_after);
        }
        assert!(!take(&bank, RwSlot::B, &NEW));
        restore(&bank);
        assert!(!take(&bank, RwSlot::B, &NEW), "the record is valid");
        // The options' bytes are not touched.
        assert!((0..SLOT_TRIES).all(|at| bank.read(at) == 0x5a));
    }

    #[test]
    fn a_count_is_for_one_image_in_one_slot() {
        let bank = bank();
        while take(&bank, RwSlot::A, &OLD) {}
        while take(&bank, RwSlot::B, &NEW) {}
        // Two images without a try do not give each other new ones.
        assert_eq!(left(&bank, RwSlot::A, &OLD), 0);
        assert_eq!(left(&bank, RwSlot::B, &NEW), 0);
        assert_eq!(left(&bank, RwSlot::A, &NEW), DEFAULT_TRIAL_ATTEMPTS);
        assert!(take(&bank, RwSlot::A, &NEW));
        assert_eq!(left(&bank, RwSlot::B, &NEW), 0);
    }

    #[test]
    fn an_installed_image_has_all_its_tries_again() {
        let bank = bank();
        while take(&bank, RwSlot::A, &OLD) {}
        while take(&bank, RwSlot::B, &NEW) {}
        assert!(renew(&bank, RwSlot::B, &NEW));
        assert_eq!(left(&bank, RwSlot::B, &NEW), DEFAULT_TRIAL_ATTEMPTS);
        assert_eq!(left(&bank, RwSlot::A, &OLD), 0);
        // Also without a valid record.
        bank.write(SLOT_TRIES, !bank.read(SLOT_TRIES));
        assert!(renew(&bank, RwSlot::B, &NEW));
        assert_eq!(left(&bank, RwSlot::B, &NEW), DEFAULT_TRIAL_ATTEMPTS);
        assert!(!renew(&Stuck(bank), RwSlot::B, &OLD));
    }

    #[test]
    fn lost_or_damaged_cmos_has_no_tries() {
        // The options kept their checksum in the last two bytes before.
        let mut before = [0; 128];
        before[0x7e..].copy_from_slice(&[0x12, 0x34]);
        for lost in [[0; 128], [0xff; 128], before] {
            let bank = Bank(RefCell::new(lost));
            assert_eq!(left(&bank, RwSlot::A, &NEW), 0);
            assert!(!take(&bank, RwSlot::A, &NEW));
            assert_eq!(*bank.0.borrow(), lost);
        }
        let bank = bank();
        assert!(take(&bank, RwSlot::A, &NEW));
        for at in SLOT_TRIES..0x80 {
            for bit in 0..8 {
                bank.write(at, bank.read(at) ^ 1 << bit);
                assert_eq!(left(&bank, RwSlot::A, &NEW), 0, "{at:#x} bit {bit}");
                bank.write(at, bank.read(at) ^ 1 << bit);
            }
        }
        let stuck = Stuck(bank);
        assert!(!take(&stuck, RwSlot::A, &NEW));
    }
}
