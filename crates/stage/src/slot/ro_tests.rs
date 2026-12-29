// SPDX-License-Identifier: MIT OR Apache-2.0
//! Power-cut injection and RO fallback tests over real FFS-built slot images.

use super::super::tests::{build_slot_image, verification_key};
use super::*;
use crate::boot::{LoadError, MemoryPolicy, MemoryWindow};
use crate::root::SliceBootMedia;
use fstart_core::ffs::trust::TrustBlock;
use fstart_core::services::{BootMedia, FlashRegion, ServiceError};
use fstart_ffs::root::{BootstrapDescriptor, ROOT_SIZE};
use fstart_ffs::slot_state::{
    DEFAULT_TRIAL_ATTEMPTS, ERASED_BYTE, Phase, RECORDS_PER_SECTOR, SECTOR_SIZE, ScanStatus, Slot,
    SlotExtent, SlotLayout, begin_install, commit_trial, confirm_trial, esrt_status,
    program_record_verified, scan_journal,
};
use p384::ecdsa::SigningKey;
use std::vec;
use std::vec::Vec;

const FAMILY: [u8; 16] = *b"POWER-CUT-TEST-1";
const WINDOW: MemoryWindow = MemoryWindow {
    start: 0x0100_0000,
    size: 0x1000,
};
const SLOT_SIZE: u32 = 0x4000;
const LAYOUT: SlotLayout = SlotLayout::RoAB {
    state_sector_0: 0x0000,
    state_sector_1: 0x1000,
    slot_a: SlotExtent {
        offset: 0x2000,
        size: SLOT_SIZE,
    },
    slot_b: SlotExtent {
        offset: 0x6000,
        size: SLOT_SIZE,
    },
};
const RO_A_LAYOUT: SlotLayout = SlotLayout::RoA {
    state_sector_0: 0x0000,
    state_sector_1: 0x1000,
    slot_a: SlotExtent {
        offset: 0x2000,
        size: SLOT_SIZE,
    },
};
const FLASH_SIZE: usize = 0xa000;

/// How the injected power cut hits the N-th program or erase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cut {
    /// Half of the operation lands.
    Torn,
    /// The operation completes, power is lost before the next one.
    After,
}

struct FaultFlash {
    data: Vec<u8>,
    ops: usize,
    cut: Option<(usize, Cut)>,
    /// Power is off: every access fails until the next boot.
    dead: bool,
}

impl FaultFlash {
    fn op(&mut self) -> Result<Option<Cut>, ServiceError> {
        if self.dead {
            return Err(ServiceError::HardwareError);
        }
        let index = self.ops;
        self.ops += 1;
        Ok(self
            .cut
            .filter(|&(at, _)| at == index)
            .map(|(_, kind)| kind))
    }
}

impl FlashRegion for FaultFlash {
    fn read(&mut self, offset: u32, buf: &mut [u8]) -> Result<(), ServiceError> {
        if self.dead {
            return Err(ServiceError::HardwareError);
        }
        let start = offset as usize;
        buf.copy_from_slice(&self.data[start..start + buf.len()]);
        Ok(())
    }

    fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), ServiceError> {
        let cut = self.op()?;
        let start = offset as usize;
        let landed = match cut {
            Some(Cut::Torn) => data.len() / 2,
            _ => data.len(),
        };
        for (dst, &src) in self.data[start..start + landed].iter_mut().zip(data) {
            *dst &= src;
        }
        if cut.is_some() {
            self.dead = true;
            return Err(ServiceError::HardwareError);
        }
        Ok(())
    }

    fn erase(&mut self, offset: u32, length: u32) -> Result<(), ServiceError> {
        let cut = self.op()?;
        let start = offset as usize;
        let landed = match cut {
            Some(Cut::Torn) => length as usize / 2,
            _ => length as usize,
        };
        self.data[start..start + landed].fill(ERASED_BYTE);
        if cut.is_some() {
            self.dead = true;
            return Err(ServiceError::HardwareError);
        }
        Ok(())
    }
}

struct Media(Vec<u8>);

impl BootMedia for Media {
    fn read_at(&self, offset: usize, buf: &mut [u8]) -> Result<usize, ServiceError> {
        let end = offset
            .checked_add(buf.len())
            .filter(|&end| end <= self.0.len())
            .ok_or(ServiceError::InvalidParam)?;
        buf.copy_from_slice(&self.0[offset..end]);
        Ok(buf.len())
    }

    fn size(&self) -> usize {
        self.0.len()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Image {
    fw: u32,
    sec: u64,
    /// RW crashes before confirming a trial of this image.
    broken: bool,
}

fn ro_key() -> SigningKey {
    SigningKey::from_slice(&[0x5a; 48]).unwrap()
}

/// A real FFS-built signed slot image whose mainstage loads into [`WINDOW`].
fn slot_image(key: &SigningKey, image: Image) -> (Vec<u8>, [u8; 32]) {
    build_slot_image(
        key,
        FAMILY,
        image.fw,
        image.sec,
        WINDOW.start,
        SLOT_SIZE as usize,
    )
}

struct Board {
    layout: SlotLayout,
    flash: FaultFlash,
    trust: TrustBlock,
    policy: RoPolicy,
}

impl Board {
    /// A board fresh from the factory (`used == 0`: first journal record) or
    /// one whose journal already holds `used` records in its first sector.
    fn factory(key: &SigningKey, v1: &[u8], v1_digest: &[u8; 32], used: usize) -> Self {
        let mut data = vec![ERASED_BYTE; FLASH_SIZE];
        for slot in [Slot::A, Slot::B] {
            let extent = LAYOUT.extent(slot).unwrap();
            data[extent.offset as usize..(extent.offset + extent.size) as usize]
                .copy_from_slice(v1);
        }
        let mut record = SlotStateRecord::initial(Slot::A, Slot::B, 1, 1, v1_digest);
        for cell in 0..used.max(1) {
            let encoded = record.encode();
            data[cell * encoded.len()..(cell + 1) * encoded.len()].copy_from_slice(&encoded);
            record.seq += 1;
        }
        let mut trust = TrustBlock::placeholder();
        trust.image_family = FAMILY;
        trust.keys[0] = verification_key(0, key);
        trust.set_key_count(1);
        trust.set_minimum_security_version(1);
        Self {
            layout: LAYOUT,
            flash: FaultFlash {
                data,
                ops: 0,
                cut: None,
                dead: false,
            },
            trust,
            policy: RoPolicy {
                flash_capacity: FLASH_SIZE as u32,
                provisioned: true,
                stage: StageContract {
                    load_addr: WINDOW.start,
                    capacity: WINDOW.size,
                    start: StageStart::Loaded {
                        compression: fstart_core::Compression::None,
                        workspace: WINDOW.size,
                    },
                },
            },
        }
    }

    fn reboot(&mut self) {
        self.flash.dead = false;
    }

    fn ro(&mut self) -> RoBoot<()> {
        let media = Media(self.flash.data.clone());
        let mut load = |slice: &SliceBootMedia<'_, Media>,
                        descriptor: &BootstrapDescriptor,
                        _: &MemoryPolicy<'_>|
         -> Result<(), LoadError> {
            let mut stage = vec![0; descriptor.stored_size as usize];
            slice
                .read_at(descriptor.offset as usize, &mut stage)
                .map_err(|_| LoadError::Bounds)?;
            if fstart_crypto::digest::hash_sha256(&stage) != descriptor.stored_digest {
                return Err(LoadError::StoredDigest);
            }
            Ok(())
        };
        run(
            "power-cut ro",
            self.layout,
            &self.trust,
            &self.policy,
            &mut self.flash,
            &media,
            &mut load,
        )
    }

    fn record(&self) -> Option<SlotStateRecord> {
        let (s0, s1) = self.layout.state_sectors();
        let sector = |base: u32| &self.flash.data[base as usize..base as usize + SECTOR_SIZE];
        match scan_journal(sector(s0), sector(s1)).status {
            ScanStatus::Valid { record, .. } => Some(record),
            _ => None,
        }
    }

    /// Install `image` into the inactive slot the way the capsule backend
    /// does. `Ok(false)` when the journal refuses an install now.
    fn install(
        &mut self,
        ctx: &fstart_ffs::slot_state::TrialConfirm,
        image: &[u8],
        digest: &[u8; 32],
        meta: Image,
    ) -> Result<bool, ServiceError> {
        let target = ctx.running_slot.other_rw().unwrap_or(Slot::A);
        let fallback = ctx.running_slot;
        match begin_install(
            &mut self.flash,
            ctx,
            target,
            fallback,
            meta.fw,
            meta.sec,
            digest,
        ) {
            Err(ServiceError::InvalidParam) if !self.flash.dead => return Ok(false),
            other => other?,
        };
        let extent = self.layout.extent(target).unwrap();
        self.flash.erase(extent.offset, extent.size)?;
        let (root, body) = image.split_at(ROOT_SIZE);
        self.flash.program(extent.offset + ROOT_SIZE as u32, body)?;
        self.flash.program(extent.offset, root)?;
        let mut readback = vec![0; image.len()];
        self.flash.read(extent.offset, &mut readback)?;
        assert_eq!(readback, image);
        commit_trial(
            &mut self.flash,
            ctx,
            target,
            fallback,
            meta.fw,
            meta.sec,
            digest,
        )?;
        Ok(true)
    }
}

fn expect_rw(boot: RoBoot<()>) -> RwBoot<()> {
    match boot {
        RoBoot::Rw(rw) => rw,
        RoBoot::Ro(ro) => panic!("expected RW boot, got RO recovery ({:?})", ro.reason),
    }
}

fn expect_ro(boot: RoBoot<()>) -> RoRecovery {
    match boot {
        RoBoot::Ro(ro) => ro,
        RoBoot::Rw(rw) => panic!("expected RO recovery boot, got RW slot {:?}", rw.slot),
    }
}

/// What one run observed, compared against the fault-free run.
#[derive(Debug)]
struct Outcome {
    ops: usize,
    boots: usize,
    /// The injected power cut happened.
    cut_hit: bool,
}

const V1: Image = Image {
    fw: 1,
    sec: 1,
    broken: false,
};
const GOALS: [Image; 3] = [
    Image {
        fw: 2,
        sec: 2,
        broken: false,
    },
    Image {
        fw: 3,
        sec: 2,
        broken: true,
    },
    Image {
        fw: 4,
        sec: 3,
        broken: false,
    },
];

struct LifecycleFixtures {
    key: SigningKey,
    v1: Vec<u8>,
    v1_digest: [u8; 32],
    goals: Vec<(Image, Vec<u8>, [u8; 32])>,
}

impl LifecycleFixtures {
    fn build() -> Self {
        let key = ro_key();
        let (v1, v1_digest) = slot_image(&key, V1);
        let goals = GOALS
            .iter()
            .map(|&g| {
                let (bytes, digest) = slot_image(&key, g);
                (g, bytes, digest)
            })
            .collect();
        Self {
            key,
            v1,
            v1_digest,
            goals,
        }
    }
}

fn lifecycle(fixtures: &LifecycleFixtures, cut: Option<(usize, Cut)>, used: usize) -> Outcome {
    let known = |digest: &[u8; 32]| {
        *digest == fixtures.v1_digest || fixtures.goals.iter().any(|(_, _, d)| d == digest)
    };
    let broken = fixtures.goals.iter().find(|(g, _, _)| g.broken).unwrap();

    let mut board = Board::factory(&fixtures.key, &fixtures.v1, &fixtures.v1_digest, used);
    board.flash.cut = cut;
    let mut goal = 0;
    let mut broken_boots = 0;
    let mut broken_retired = false;
    let mut boots = 0;
    let mut cut_hit = false;

    while goal < fixtures.goals.len() {
        boots += 1;
        assert!(
            boots < 60,
            "lifecycle stuck (cut {cut:?}, used {used}) at goal {goal}"
        );
        cut_hit |= board.flash.dead;
        board.reboot();

        let boot = expect_rw(board.ro());
        assert!(known(&boot.root_digest), "RO booted an unknown image");
        if boot.root_digest == broken.2 {
            assert!(
                !broken_retired,
                "exhausted candidate booted again (cut {cut:?})"
            );
            broken_boots += 1;
            assert!(broken_boots <= usize::from(DEFAULT_TRIAL_ATTEMPTS));
        }
        if board.flash.dead {
            continue;
        }

        let mut ctx = boot.handoff(LAYOUT).trial_confirm().unwrap();
        // The broken image crashes before RW confirms its trial.
        if ctx.trial_active && boot.root_digest == broken.2 {
            continue;
        }
        if confirm_trial(&mut board.flash, &mut ctx).is_err() {
            assert!(
                board.flash.dead,
                "RW journal maintenance failed (cut {cut:?})"
            );
            continue;
        }

        let record = board.record().expect("RW leaves a valid journal");
        if record.phase == Phase::Stable
            && record.last_attempt_ver == broken.0.fw
            && record.last_attempt_status == esrt_status::UNSUCCESSFUL
        {
            broken_retired = true;
        }

        let (meta, image, digest) = &fixtures.goals[goal];
        let done = if meta.broken {
            broken_retired
        } else {
            boot.root_digest == *digest && !ctx.trial_active && record.root_digest == *digest
        };
        if done {
            goal += 1;
            continue;
        }
        let pending_trial =
            record.phase == Phase::Trial && record.root_digest == *digest && record.tries_left > 0;
        if pending_trial {
            continue;
        }
        match board.install(&ctx, image, digest, *meta) {
            Ok(_) => {}
            Err(_) => assert!(board.flash.dead, "install failed (cut {cut:?})"),
        }
    }

    // A cut in the last confirmation leaves it to the next boot.
    for _ in 0..4 {
        cut_hit |= board.flash.dead;
        board.reboot();
        let boot = expect_rw(board.ro());
        assert_eq!(boot.root_digest, fixtures.goals[fixtures.goals.len() - 1].2);
        if board.flash.dead {
            continue;
        }
        let mut ctx = boot.handoff(LAYOUT).trial_confirm().unwrap();
        if confirm_trial(&mut board.flash, &mut ctx).is_err() {
            assert!(board.flash.dead);
        }
    }
    let last = &fixtures.goals[fixtures.goals.len() - 1];
    let record = board.record().unwrap();
    assert_eq!(record.phase, Phase::Stable, "cut {cut:?}");
    assert_eq!(record.root_digest, last.2);
    assert!(broken_retired);
    Outcome {
        ops: board.flash.ops,
        boots,
        cut_hit: cut_hit || board.flash.dead,
    }
}

#[test]
fn lifecycle_without_faults_installs_and_falls_back() {
    let fixtures = LifecycleFixtures::build();
    let outcome = lifecycle(&fixtures, None, 0);
    // v2: install, trial, confirm; v3: install, three failed trials, the
    // fallback; v4: install, trial, confirm.
    assert!(outcome.boots >= 9 && outcome.ops > 20, "{outcome:?}");
}

#[test]
fn power_cut_at_every_flash_operation_recovers() {
    let fixtures = LifecycleFixtures::build();
    let workers = std::thread::available_parallelism()
        .map(core::num::NonZeroUsize::get)
        .unwrap_or(1)
        .min(RECORDS_PER_SECTOR);
    let next_used = std::sync::atomic::AtomicUsize::new(0);
    // Every starting fill of the first journal sector, so the
    // reservations meet the sector end at every distance.
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let used = next_used.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if used >= RECORDS_PER_SECTOR {
                        break;
                    }
                    let total = lifecycle(&fixtures, None, used).ops;
                    for at in 0..total {
                        for kind in [Cut::Torn, Cut::After] {
                            let outcome = lifecycle(&fixtures, Some((at, kind)), used);
                            assert!(outcome.cut_hit, "cut {at} never fired (used {used})");
                        }
                    }
                }
            });
        }
    });
}

#[test]
fn both_slots_corrupt_boots_ro() {
    let key = ro_key();
    let (v1, v1_digest) = slot_image(&key, V1);

    // 1. Both Roots are damaged: RO boots itself and hands off Slot::Recovery.
    let mut board = Board::factory(&key, &v1, &v1_digest, 1);
    for slot in [Slot::A, Slot::B] {
        let ext = LAYOUT.extent(slot).unwrap();
        board.flash.data[ext.offset as usize] ^= 0xff;
    }
    let ro = expect_ro(board.ro());
    assert_eq!(ro.reason, RecoveryReason::NoValidRwSlot);
    let handoff = ro.handoff(LAYOUT);
    assert_eq!(handoff.slot(), Some(Slot::Recovery));
    assert!(handoff.is_recovery());
    let mut ctx = handoff.trial_confirm().unwrap();
    assert!(!ctx.trial_active);
    assert!(!confirm_trial(&mut board.flash, &mut ctx).unwrap());

    // 2. Both slots have valid Roots, but their mainstage bytes are corrupt
    //    (load verification fails for active and fallback): falls back to RO.
    let mut load_fail = Board::factory(&key, &v1, &v1_digest, 1);
    for slot in [Slot::A, Slot::B] {
        let ext = LAYOUT.extent(slot).unwrap();
        load_fail.flash.data[ext.offset as usize + ROOT_SIZE] ^= 0xff;
    }
    let ro = expect_ro(load_fail.ro());
    assert_eq!(ro.reason, RecoveryReason::NoValidRwSlot);
    assert_eq!(ro.handoff(LAYOUT).slot(), Some(Slot::Recovery));
}

#[test]
fn ro_a_corrupt_slot_a_boots_ro() {
    let key = ro_key();
    let (v1, v1_digest) = slot_image(&key, V1);

    let mut board = Board::factory(&key, &v1, &v1_digest, 1);
    board.layout = RO_A_LAYOUT;
    board.flash.data.truncate(0x6000);
    board.policy.flash_capacity = 0x6000;
    let init = SlotStateRecord::initial(Slot::A, Slot::Recovery, 1, 1, &v1_digest);
    board.flash.data[0..SECTOR_SIZE].fill(ERASED_BYTE);
    program_record_verified(&mut board.flash, 0, &init).unwrap();

    // Corrupt Slot A's stage payload first (Root valid, load fails, no Slot B).
    let ext = RO_A_LAYOUT.extent(Slot::A).unwrap();
    board.flash.data[ext.offset as usize + ROOT_SIZE] ^= 0xff;
    let ro = expect_ro(board.ro());
    assert_eq!(ro.reason, RecoveryReason::NoValidRwSlot);
    let handoff = ro.handoff(RO_A_LAYOUT);
    assert_eq!(handoff.slot(), Some(Slot::Recovery));
    assert!(handoff.is_recovery());

    // Corrupt Slot A's Root as well: RO still boots with NoValidRwSlot.
    board.reboot();
    board.flash.data[ext.offset as usize] ^= 0xff;
    let ro = expect_ro(board.ro());
    assert_eq!(ro.reason, RecoveryReason::NoValidRwSlot);
    assert_eq!(ro.handoff(RO_A_LAYOUT).slot(), Some(Slot::Recovery));
}

#[test]
fn failed_journal_write_before_trial_debit_boots_ro_without_booting_trial() {
    let key = ro_key();
    let (v1, v1_digest) = slot_image(&key, V1);
    let mut board = Board::factory(&key, &v1, &v1_digest, 1);
    board.layout = RO_A_LAYOUT;
    board.flash.data.truncate(0x6000);
    board.policy.flash_capacity = 0x6000;

    let trial = SlotStateRecord::initial(Slot::A, Slot::Recovery, 1, 1, &v1_digest)
        .next_trial(Slot::A, Slot::Recovery, 2, 1, 1, &v1_digest)
        .unwrap();
    board.flash.data[0..SECTOR_SIZE].fill(ERASED_BYTE);
    program_record_verified(&mut board.flash, 0, &trial).unwrap();

    // Fail the very first flash program (the trial debit append in RO).
    board.flash.ops = 0;
    board.flash.cut = Some((0, Cut::Torn));
    let ro = expect_ro(board.ro());
    assert_eq!(ro.reason, RecoveryReason::JournalWriteError);
    assert!(board.flash.dead);
    let handoff = ro.handoff(RO_A_LAYOUT);
    assert_eq!(handoff.slot(), Some(Slot::Recovery));
    assert_eq!(handoff.trial_active, 0);
}

#[test]
fn unreadable_journal_boots_ro() {
    let key = ro_key();
    let (v1, v1_digest) = slot_image(&key, V1);
    let mut board = Board::factory(&key, &v1, &v1_digest, 1);
    board.flash.dead = true;

    let ro = expect_ro(board.ro());
    assert_eq!(ro.reason, RecoveryReason::JournalReadError);
    assert_eq!(ro.record, None);
    assert_eq!(ro.handoff(LAYOUT).slot(), Some(Slot::Recovery));
}

#[test]
fn failed_fallback_persist_boots_ro_without_booting_fallback() {
    let key = ro_key();
    let (v1, v1_digest) = slot_image(&key, V1);
    let mut board = Board::factory(&key, &v1, &v1_digest, 1);
    // Corrupt Slot A's mainstage payload so its Root verifies, its stage load
    // fails, and RO loads Slot B as the journal fallback.
    let ext_a = LAYOUT.extent(Slot::A).unwrap();
    board.flash.data[ext_a.offset as usize + ROOT_SIZE] ^= 0xff;

    // Fail the very first flash program (persisting the fallback switch to Slot B).
    board.flash.ops = 0;
    board.flash.cut = Some((0, Cut::Torn));
    let ro = expect_ro(board.ro());
    assert_eq!(ro.reason, RecoveryReason::JournalWriteError);
    assert!(board.flash.dead);
    assert_eq!(ro.handoff(LAYOUT).slot(), Some(Slot::Recovery));
}

#[test]
fn blank_journal_stage_corruption_falls_back_to_slot_b_and_then_ro() {
    let key = ro_key();
    let (v1, v1_digest) = slot_image(&key, V1);
    let mut board = Board::factory(&key, &v1, &v1_digest, 1);
    // Erase the journal (factory bring-up) and keep both slots.
    board.flash.data[0..2 * SECTOR_SIZE].fill(ERASED_BYTE);
    board.policy.provisioned = false;

    // Corrupt Slot A's stage bytes while leaving its Root intact.
    let ext_a = LAYOUT.extent(Slot::A).unwrap();
    board.flash.data[ext_a.offset as usize + ROOT_SIZE] ^= 0xff;
    let boot = expect_rw(board.ro());
    assert_eq!(boot.slot, RwSlot::B);
    assert_eq!(boot.record, None);

    // Corrupt Slot B's stage bytes too: RO falls back to itself.
    let ext_b = LAYOUT.extent(Slot::B).unwrap();
    board.flash.data[ext_b.offset as usize + ROOT_SIZE] ^= 0xff;
    let ro = expect_ro(board.ro());
    assert_eq!(ro.reason, RecoveryReason::NoValidRwSlot);

    // RO/A with Slot A's stage corrupted also falls back to RO.
    board.layout = RO_A_LAYOUT;
    let ro = expect_ro(board.ro());
    assert_eq!(ro.reason, RecoveryReason::NoValidRwSlot);
}

/// RO/A: A is damaged, so RO repairs it, and a repair whose
/// trial is damaged in turn can be repaired again. Power fails at every
/// flash operation of the first repair.
#[test]
fn ro_a_repair_survives_each_flash_cut_and_a_damaged_trial() {
    let key = ro_key();
    let (candidate, digest) = slot_image(&key, GOALS[0]);
    let recover = |board: &mut Board| {
        let ro = expect_ro(board.ro());
        assert_eq!(ro.reason, RecoveryReason::NoValidRwSlot);
        ro.handoff(RO_A_LAYOUT).trial_confirm().unwrap()
    };
    let run = |cut| {
        let mut board = Board::factory(&key, &candidate, &digest, 0);
        board.layout = RO_A_LAYOUT;
        board.policy.provisioned = false;
        board.flash.data.fill(ERASED_BYTE);
        let ctx = recover(&mut board);
        board.flash.cut = cut;
        let installed = board.install(&ctx, &candidate, &digest, GOALS[0]);
        let ops = board.flash.ops;
        assert_eq!(installed.is_ok(), cut.is_none());
        board.reboot();
        if matches!(board.ro(), RoBoot::Ro(_)) {
            board.reboot();
            let ctx = recover(&mut board);
            assert!(board.install(&ctx, &candidate, &digest, GOALS[0]).unwrap());
        }
        let a = RO_A_LAYOUT.extent(Slot::A).unwrap().offset as usize;
        for damage in [a, a + ROOT_SIZE] {
            board.flash.data[damage] ^= 1;
            board.reboot();
            let ro = expect_ro(board.ro());
            let ctx = ro.handoff(RO_A_LAYOUT).trial_confirm().unwrap();
            assert!(board.install(&ctx, &candidate, &digest, GOALS[0]).unwrap());
            board.reboot();
            assert!(expect_rw(board.ro()).trial_active);
        }
        ops
    };
    for at in 0..run(None) {
        for kind in [Cut::Torn, Cut::After] {
            run(Some((at, kind)));
        }
    }
}

/// RO could not retire a failed trial: every cell of the journal is used or
/// torn. The repair must still get past the stranded `Trial` record.
#[test]
fn repair_gets_past_a_trial_ro_could_not_retire() {
    let key = ro_key();
    let (v1, digest) = slot_image(&key, V1);
    let (candidate, candidate_digest) = slot_image(&key, GOALS[0]);
    for layout in [RO_A_LAYOUT, LAYOUT] {
        let mut board = Board::factory(&key, &v1, &digest, 0);
        board.layout = layout;
        let fallback = if layout.is_ab() {
            Slot::B
        } else {
            Slot::Recovery
        };
        let trial = SlotStateRecord::initial(Slot::A, fallback, 1, 1, &digest)
            .next_installing(Slot::A, fallback, 1, 1, &digest)
            .and_then(|r| r.next_trial(Slot::A, fallback, 1, 1, 1, &digest))
            .unwrap();
        board.flash.data[..2 * SECTOR_SIZE].fill(ERASED_BYTE);
        let last = SECTOR_SIZE - trial.encode().len();
        board.flash.data[last..SECTOR_SIZE].copy_from_slice(&trial.encode());
        for slot in [Slot::A, Slot::B] {
            if let Some(extent) = layout.extent(slot) {
                board.flash.data[extent.offset as usize] ^= 1;
            }
        }
        let ro = expect_ro(board.ro());
        assert_eq!(ro.reason, RecoveryReason::NoValidRwSlot);
        assert_eq!(board.record().unwrap().phase, Phase::Trial);
        let ctx = ro.handoff(layout).trial_confirm().unwrap();
        assert!(
            board
                .install(&ctx, &candidate, &candidate_digest, GOALS[0])
                .unwrap()
        );
        board.reboot();
        assert!(expect_rw(board.ro()).trial_active);
    }
}
