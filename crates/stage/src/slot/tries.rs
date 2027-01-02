// SPDX-License-Identifier: MIT OR Apache-2.0
//! How often RO may still try a slot that is not confirmed, and whether it was
//! asked to start itself once: eight bytes that survive a reset.
//!
//! Each slot's count names its image. Without a valid record no slot has a
//! try and no request counts, so a lost battery leads to the confirmed slot
//! and never to more tries. Ring 0 can write the record: this limits a broken
//! image, not an attacker.
//!
//! Some chipsets reset as a step of their own setup. [`continue_after_reset`]
//! notes that, so one boot takes one try, or one request, over all its passes.

use super::{BootMode, BootRegion, RecoveryReason, RwSlot, Slot};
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

/// Which pass of a boot follows a planned reset. The reset after the last one
/// starts a new boot, so a chipset that never stops resetting runs out of
/// tries, or loses the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pass {
    First,
    Second,
}

impl Pass {
    const fn next(self) -> Option<Self> {
        match self {
            Self::First => Some(Self::Second),
            Self::Second => None,
        }
    }
}

/// What the next start of RO does, and what the running one was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// RO chooses a slot.
    Choice,
    /// The next reset starts RO itself.
    RecoveryRequested,
    /// RO runs because of a request. The next reset is a [`Mode::Choice`], but
    /// a resume must come back to RO.
    RecoveryRunning,
    /// The boot of this slot, which was paid for, goes on after the reset.
    /// [`Slot::Recovery`] is a requested one.
    Continue(Slot, Pass),
    /// It did go on: as [`Mode::Choice`], or as [`Mode::RecoveryRunning`].
    Continued(Slot, Pass),
}

impl Mode {
    /// Every mode with the value that is mixed into the last byte of the
    /// checksum. So a step from one to the other changes a single byte: a power
    /// cut leaves the old one or the new one, with the tries.
    const CODES: [(Self, u8); 15] = [
        (Self::Choice, 0),
        (Self::RecoveryRequested, 0x5a),
        (Self::RecoveryRunning, 0xa5),
        (Self::Continue(Slot::A, Pass::First), 0x0f),
        (Self::Continued(Slot::A, Pass::First), 0xf0),
        (Self::Continue(Slot::A, Pass::Second), 0x33),
        (Self::Continued(Slot::A, Pass::Second), 0xcc),
        (Self::Continue(Slot::B, Pass::First), 0x3c),
        (Self::Continued(Slot::B, Pass::First), 0xc3),
        (Self::Continue(Slot::B, Pass::Second), 0x55),
        (Self::Continued(Slot::B, Pass::Second), 0xaa),
        (Self::Continue(Slot::Recovery, Pass::First), 0x66),
        (Self::Continued(Slot::Recovery, Pass::First), 0x99),
        (Self::Continue(Slot::Recovery, Pass::Second), 0x69),
        (Self::Continued(Slot::Recovery, Pass::Second), 0x96),
    ];

    /// The value of a mode, all of which are in [`Self::CODES`].
    fn code(self) -> Option<u8> {
        let entry = Self::CODES.iter().find(|(mode, _)| *mode == self);
        entry.map(|(_, code)| *code)
    }

    const fn is_recovery_running(self) -> bool {
        matches!(
            self,
            Self::RecoveryRunning
                | Self::Continue(Slot::Recovery, _)
                | Self::Continued(Slot::Recovery, _)
        )
    }
}

/// Any two codes differ in four bits or more.
const _: () = {
    let mut a = 0;
    while a < Mode::CODES.len() {
        let mut b = 0;
        while b < a {
            assert!((Mode::CODES[a].1 ^ Mode::CODES[b].1).count_ones() >= 4);
            b += 1;
        }
        a += 1;
    }
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct State {
    slots: [Count; 2],
    mode: Mode,
}

#[derive(Clone, Copy, FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned)]
#[repr(C)]
struct Record {
    slots: [Count; 2],
    /// The low half of the CRC32C of `slots`, the last byte XOR the [`Mode`].
    checksum: [u8; 2],
}

pub const RECORD_SIZE: usize = size_of::<Record>();
const _: () = assert!(SLOT_TRIES as usize + RECORD_SIZE == 0x80);

/// Where a platform keeps the record: any eight bytes that survive a reset.
/// They may get lost with the power, and need no meaningful first value. A
/// write that fails needs no report, as it is read back.
pub trait Storage {
    fn load_record(&self) -> [u8; RECORD_SIZE];
    /// Written in order. A byte that does not change must not get lost if the
    /// power fails.
    fn store_record(&self, record: &[u8; RECORD_SIZE]);
}

/// Update delivery requires real storage. A read-only boot can use
/// [`Unavailable`] for selection but must not accept an image for trial.
pub trait Persistent: Storage {}

impl<R: Ram + ?Sized> Persistent for R {}

/// The last bytes of CMOS bank 0.
impl<R: Ram + ?Sized> Storage for R {
    fn load_record(&self) -> [u8; RECORD_SIZE] {
        core::array::from_fn(|at| self.read(SLOT_TRIES + at as u8))
    }

    fn store_record(&self, record: &[u8; RECORD_SIZE]) {
        for (at, byte) in (SLOT_TRIES..).zip(record) {
            self.write(at, *byte);
        }
    }
}

/// For a platform that keeps nothing across a reset. RO starts only slots that
/// are marked, such as those of a factory image: none on trial, and itself
/// only if no slot starts. An update can't get its tries, so do not offer one.
#[derive(Debug, Clone, Copy, Default)]
pub struct Unavailable;

impl Storage for Unavailable {
    /// Not a valid record in any [`Mode`].
    fn load_record(&self) -> [u8; RECORD_SIZE] {
        [0; RECORD_SIZE]
    }

    fn store_record(&self, _: &[u8; RECORD_SIZE]) {}
}

impl State {
    fn record(self) -> Option<Record> {
        let [low, high, ..] = crc32c(self.slots.as_bytes()).to_le_bytes();
        Some(Record {
            slots: self.slots,
            checksum: [low, high ^ self.mode.code()?],
        })
    }

    fn load(storage: &(impl Storage + ?Sized)) -> Option<Self> {
        let Record { slots, checksum } = Record::read_from_bytes(&storage.load_record()).ok()?;
        let [low, high, ..] = crc32c(slots.as_bytes()).to_le_bytes();
        Mode::CODES
            .iter()
            .find(|(_, code)| [low, high ^ code] == checksum)
            .map(|&(mode, _)| Self { slots, mode })
    }

    /// Whether the storage now holds this.
    fn store(self, storage: &(impl Storage + ?Sized)) -> bool {
        let Some(record) = self.record() else {
            return false;
        };
        storage.store_record(&zerocopy::transmute!(record));
        Self::load(storage) == Some(self)
    }

    /// The pass that starts now, if the boot of this image in `slot` goes on.
    fn continues(&self, slot: RwSlot, root_digest: &[u8; 32]) -> Option<Pass> {
        match self.mode {
            Mode::Continue(of, pass)
                if of == slot.as_slot()
                    && root_digest.starts_with(&self.slots[slot.index()].image) =>
            {
                Some(pass)
            }
            _ => None,
        }
    }
}

/// The tries left for the image with this root in `slot`. A count for another
/// image does not apply: a new one has them all. The one that a boot took is
/// among them while that boot goes on after a planned reset.
pub fn left(storage: &(impl Storage + ?Sized), slot: RwSlot, root_digest: &[u8; 32]) -> u8 {
    let Some(state) = State::load(storage) else {
        return 0;
    };
    let count = state.slots[slot.index()];
    if !root_digest.starts_with(&count.image) {
        return DEFAULT_TRIAL_ATTEMPTS;
    }
    let taken = u8::from(state.continues(slot, root_digest).is_some());
    count.left.saturating_add(taken).min(DEFAULT_TRIAL_ATTEMPTS)
}

/// Take one try of that image. RO starts it only if this returns true: there
/// was one, and the storage reads back as written.
#[must_use]
pub fn take(storage: &(impl Storage + ?Sized), slot: RwSlot, root_digest: &[u8; 32]) -> bool {
    let (Some(left), Some(mut state)) = (
        left(storage, slot, root_digest).checked_sub(1),
        State::load(storage),
    ) else {
        return false;
    };
    // A slot starts, whatever became of a request.
    state.mode = state
        .continues(slot, root_digest)
        .map_or(Mode::Choice, |pass| Mode::Continued(slot.as_slot(), pass));
    let image = [root_digest[0], root_digest[1]];
    state.slots[slot.index()] = Count { image, left };
    state.store(storage)
}

/// Before a reset that is a step of the chipset's setup, and not a failure:
/// the running boot goes on after it, without another try or request.
///
/// Not for a resume, which took neither. True if the boot costs nothing more:
/// also if it did not cost anything, such as that of a confirmed slot. False
/// after the last [`Pass`], or if the record is damaged. The platform
/// resets in either case.
pub fn continue_after_reset(storage: &(impl Storage + ?Sized), running: &BootRegion) -> bool {
    match running.mode {
        BootMode::RwSlot { slot, handoff } if handoff.trial_active != 0 => {
            continue_boot(storage, slot.as_slot())
        }
        BootMode::RoRecovery {
            reason: RecoveryReason::Requested { .. },
            ..
        } => continue_boot(storage, Slot::Recovery),
        BootMode::Plain | BootMode::RwSlot { .. } | BootMode::RoRecovery { .. } => true,
    }
}

fn continue_boot(storage: &(impl Storage + ?Sized), running: Slot) -> bool {
    let Some(state) = State::load(storage) else {
        return false;
    };
    let pass = match (state.mode, running) {
        (Mode::Choice, Slot::A | Slot::B) | (Mode::RecoveryRunning, Slot::Recovery) => {
            Some(Pass::First)
        }
        (Mode::Continued(of, pass), _) if of == running => pass.next(),
        _ => None,
    };
    let Some(pass) = pass else {
        return false;
    };
    let mode = Mode::Continue(running, pass);
    State { mode, ..state }.store(storage)
}

/// Start a new record if there is no valid one: every image has all its tries.
/// Only for a boot that does not need a try.
pub fn restore(storage: &(impl Storage + ?Sized)) {
    if State::load(storage).is_none() {
        let count = Count {
            image: [0; 2],
            left: DEFAULT_TRIAL_ATTEMPTS,
        };
        let state = State {
            slots: [count; 2],
            mode: Mode::Choice,
        };
        state.store(storage);
    }
}

/// Initialize a missing or damaged record like [`restore`], and clear any
/// leftover planned-reset continuation state back to [`Mode::Choice`].
/// For a fresh reset that enters a confirmed slot or unrequested RO recovery,
/// where no continuation can still be active.
pub fn settle(storage: &(impl Storage + ?Sized)) {
    match State::load(storage) {
        None => restore(storage),
        Some(state) if matches!(state.mode, Mode::Continue(..) | Mode::Continued(..)) => {
            let _ = State {
                mode: Mode::Choice,
                ..state
            }
            .store(storage);
        }
        Some(_) => {}
    }
}

/// Give the image with this root all its tries, also if it had used them up.
/// For an update, while `slot` has no valid root.
#[must_use]
pub fn renew(storage: &(impl Storage + ?Sized), slot: RwSlot, root_digest: &[u8; 32]) -> bool {
    restore(storage);
    let Some(mut state) = State::load(storage) else {
        return false;
    };
    state.slots[slot.index()] = Count {
        image: [root_digest[0], root_digest[1]],
        left: DEFAULT_TRIAL_ATTEMPTS,
    };
    state.store(storage)
}

/// Ask RO to start itself at the next reset, once. The tries stay as they are.
///
/// For the OS on a slot. False without a valid record, or if RO already runs
/// because of a request: a resume needs to know that.
#[must_use]
pub fn request_recovery(storage: &(impl Storage + ?Sized)) -> bool {
    State::load(storage)
        .filter(|state| !state.mode.is_recovery_running())
        .is_some_and(|state| {
            let mode = Mode::RecoveryRequested;
            State { mode, ..state }.store(storage)
        })
}

/// After a reset: whether RO was asked to start itself. The request is gone
/// before this returns true, so it can't repeat, except to go on after a
/// planned reset. If it is not `allowed`, it is dropped.
#[must_use]
pub fn take_recovery(storage: &(impl Storage + ?Sized), allowed: bool) -> bool {
    let Some(state) = State::load(storage) else {
        return false;
    };
    let mode = match state.mode {
        // What a slot has left of its boot is for `take`.
        Mode::Choice
        | Mode::Continue(Slot::A | Slot::B, _)
        | Mode::Continued(Slot::A | Slot::B, _) => {
            return false;
        }
        Mode::RecoveryRequested if allowed => Mode::RecoveryRunning,
        Mode::Continue(Slot::Recovery, pass) if allowed => Mode::Continued(Slot::Recovery, pass),
        Mode::RecoveryRequested
        | Mode::RecoveryRunning
        | Mode::Continue(Slot::Recovery, _)
        | Mode::Continued(Slot::Recovery, _) => Mode::Choice,
    };
    State { mode, ..state }.store(storage) && mode.is_recovery_running()
}

/// On a resume: whether the OS that slept was started from a requested
/// recovery. A request it made since is for the next reset.
pub fn in_recovery(storage: &(impl Storage + ?Sized)) -> bool {
    State::load(storage).is_some_and(|state| state.mode.is_recovery_running())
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

    /// A bank whose power fails after some writes.
    struct Failing(Bank, core::cell::Cell<usize>);
    impl Ram for Failing {
        fn read(&self, index: u8) -> u8 {
            self.0.read(index)
        }
        fn write(&self, index: u8, value: u8) {
            if let Some(left) = self.1.get().checked_sub(1) {
                self.1.set(left);
                self.0.write(index, value);
            }
        }
    }

    #[test]
    fn a_boot_on_trial_goes_on_after_planned_resets_but_not_for_ever() {
        let bank = bank();
        while take(&bank, RwSlot::A, &OLD) {}
        for left_after in (0..DEFAULT_TRIAL_ATTEMPTS).rev() {
            assert!(take(&bank, RwSlot::B, &NEW));
            for _ in [Pass::First, Pass::Second] {
                assert!(continue_boot(&bank, Slot::B));
                // Neither for another slot nor for another image.
                assert_eq!(left(&bank, RwSlot::A, &OLD), 0);
                assert_eq!(left(&bank, RwSlot::B, &NEW), left_after + 1);
                assert!(!take_recovery(&bank, true));
                assert!(take(&bank, RwSlot::B, &NEW));
                assert_eq!(left(&bank, RwSlot::B, &NEW), left_after);
            }
            assert!(!continue_boot(&bank, Slot::B));
        }
        assert!(!take(&bank, RwSlot::B, &NEW));
    }

    #[test]
    fn a_boot_that_hangs_after_a_planned_reset_still_costs_its_try() {
        let bank = bank();
        assert!(take(&bank, RwSlot::B, &NEW));
        assert!(continue_boot(&bank, Slot::B));
        assert!(take(&bank, RwSlot::B, &NEW));
        let before = left(&bank, RwSlot::B, &NEW);
        // The user resets.
        assert!(take(&bank, RwSlot::B, &NEW));
        assert_eq!(left(&bank, RwSlot::B, &NEW), before - 1);
    }

    #[test]
    fn a_requested_recovery_goes_on_after_planned_resets_but_not_for_ever() {
        let bank = bank();
        assert!(request_recovery(&bank));
        assert!(take_recovery(&bank, true));
        for _ in [Pass::First, Pass::Second] {
            assert!(continue_boot(&bank, Slot::Recovery));
            assert!(take_recovery(&bank, true));
            assert!(in_recovery(&bank) && !request_recovery(&bank));
        }
        assert!(!continue_boot(&bank, Slot::Recovery));
        assert!(!take_recovery(&bank, true) && !in_recovery(&bank));
        // The policy of RO still holds after the reset.
        assert!(request_recovery(&bank) && take_recovery(&bank, true));
        assert!(continue_boot(&bank, Slot::Recovery));
        assert!(!take_recovery(&bank, false) && !take_recovery(&bank, true));
    }

    #[test]
    fn a_power_cut_at_a_planned_reset_leaves_the_old_or_the_new_state() {
        for running in [Slot::B, Slot::Recovery] {
            let bank = bank();
            if running == Slot::Recovery {
                assert!(request_recovery(&bank) && take_recovery(&bank, true));
            } else {
                assert!(take(&bank, RwSlot::B, &NEW));
            }
            let again = |bank: &Failing| match running {
                Slot::Recovery => take_recovery(bank, true),
                _ => take(bank, RwSlot::B, &NEW),
            };
            let steps: [&dyn Fn(&Failing) -> bool; 2] =
                [&|bank| continue_boot(bank, running), &again];
            let mut bytes = *bank.0.borrow();
            for step in steps {
                let run = |writes| {
                    let bank = Bank(RefCell::new(bytes));
                    let bank = Failing(bank, core::cell::Cell::new(writes));
                    let done = step(&bank);
                    (done, *bank.0.0.borrow())
                };
                let (done, after) = run(RECORD_SIZE);
                assert!(done && after != bytes);
                for writes in 0..RECORD_SIZE {
                    let (done, cut) = run(writes);
                    assert!(cut == bytes || cut == after);
                    assert_eq!(done, cut == after);
                }
                bytes = after;
            }
        }
    }

    #[test]
    fn settle_clears_stale_continuation_without_touching_tries_or_recovery() {
        let bank = bank();
        assert!(take(&bank, RwSlot::B, &NEW));
        assert!(continue_boot(&bank, Slot::B));
        let left_before = State::load(&bank).unwrap().slots[RwSlot::B.index()].left;
        settle(&bank);
        assert_eq!(State::load(&bank).unwrap().mode, Mode::Choice);
        assert_eq!(
            State::load(&bank).unwrap().slots[RwSlot::B.index()].left,
            left_before
        );

        assert!(take(&bank, RwSlot::B, &NEW));
        assert!(continue_boot(&bank, Slot::B));
        assert!(take(&bank, RwSlot::B, &NEW));
        assert!(matches!(
            State::load(&bank).unwrap().mode,
            Mode::Continued(Slot::B, Pass::First)
        ));
        settle(&bank);
        assert_eq!(State::load(&bank).unwrap().mode, Mode::Choice);

        // Requested recovery keeps its state unless cleared by take_recovery.
        assert!(request_recovery(&bank));
        assert!(take_recovery(&bank, true));
        settle(&bank);
        assert!(in_recovery(&bank));
    }

    #[test]
    fn a_damaged_or_lost_record_is_no_request() {
        for lost in [[0; 128], [0xff; 128]] {
            let bank = Bank(RefCell::new(lost));
            assert!(!request_recovery(&bank) && !take_recovery(&bank, true));
            assert_eq!(*bank.0.borrow(), lost);
        }
        let bank = bank();
        assert!(take(&bank, RwSlot::A, &NEW));
        assert!(request_recovery(&bank));
        for at in SLOT_TRIES..0x80 {
            for bit in 0..8 {
                bank.write(at, bank.read(at) ^ 1 << bit);
                assert!(!take_recovery(&bank, true), "{at:#x} bit {bit}");
                bank.write(at, bank.read(at) ^ 1 << bit);
            }
        }
        assert!(take_recovery(&bank, true) && !take_recovery(&bank, true));
        assert!((0..SLOT_TRIES).all(|at| bank.read(at) == 0x5a));
    }
}
