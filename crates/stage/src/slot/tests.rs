// SPDX-License-Identifier: MIT OR Apache-2.0
//! RO selector tests: example-based cases built with the real FFS builder.

use super::*;
use fstart_core::ffs::{
    Compression, FileType, SegmentFlags, SegmentKind, Signature, VerificationKey,
};
use fstart_core::services::ServiceError;
use fstart_ffs::builder::{
    BootRootConfig, FfsImageConfig, InputFile, InputRegion, InputSegment, build_image_with_root,
};
use fstart_ffs::root::{BootstrapRole, ROOT_SIZE};
use fstart_ffs::slot_state::{ERASED_BYTE, SECTOR_SIZE, esrt_status};
use p384::ecdsa::{SigningKey, signature::Signer};
use std::vec;
use std::vec::Vec;

const TEST_FAMILY: [u8; 16] = *b"TEST-BOARD-00001";
const TEST_LOAD_ADDR: u64 = 0x0100_0000;
const TEST_SLOT_SIZE: usize = 0x4000;

pub(super) fn verification_key(id: u8, key: &SigningKey) -> VerificationKey {
    let point = key.verifying_key().to_sec1_point(false);
    VerificationKey::ecdsa_p384(id, point.as_bytes()[1..].try_into().unwrap())
}

pub(super) fn sign_p384(key: &SigningKey, bytes: &[u8]) -> Signature {
    let sig: p384::ecdsa::Signature = key.sign(bytes);
    Signature::ecdsa_p384(0, sig.to_bytes().into())
}

/// Build a self-contained RW slot image with its ECDSA P-384 signed `Root` at
/// byte offset `0` using the real FFS builder.
pub(super) fn build_slot_image(
    key: &SigningKey,
    family: [u8; 16],
    fw_version: u32,
    security_version: u64,
    load_addr: u64,
    slot_size: usize,
) -> (Vec<u8>, [u8; 32]) {
    let vk = verification_key(0, key);
    let stage: Vec<u8> = (0..256u32)
        .map(|i| (i as u8) ^ (fw_version as u8))
        .collect();
    let config = FfsImageConfig {
        keys: vec![vk],
        regions: vec![InputRegion::container(
            "rw",
            vec![InputFile {
                name: "mainstage".into(),
                file_type: FileType::StageCode,
                segments: vec![InputSegment {
                    name: ".flat".into(),
                    kind: SegmentKind::Code,
                    data: stage,
                    mem_size: None,
                    load_addr,
                    compression: Compression::None,
                    flags: SegmentFlags::CODE,
                }],
            }],
        )],
    };
    let root_config = BootRootConfig {
        image_family: family,
        security_version,
        fw_version,
        bootstrap: vec![("mainstage".into(), BootstrapRole::Mainstage)],
        root_at_start: true,
    };
    let signer = |b: &[u8]| Ok(sign_p384(key, b));
    let built = build_image_with_root(&config, &root_config, &signer).unwrap();
    let root_bytes = &built.image[..ROOT_SIZE];
    assert!(
        built.image.len() <= slot_size,
        "built FFS image ({}) exceeds slot size ({slot_size})",
        built.image.len()
    );
    let mut slot = vec![ERASED_BYTE; slot_size];
    slot[..built.image.len()].copy_from_slice(&built.image);
    let digest = fstart_crypto::digest::hash_sha256(root_bytes);
    (slot, digest)
}

struct MemFlash(Vec<u8>);

impl BootMedia for MemFlash {
    fn read_at(&self, offset: usize, buf: &mut [u8]) -> Result<usize, ServiceError> {
        let end = offset
            .checked_add(buf.len())
            .ok_or(ServiceError::InvalidParam)?;
        if end > self.0.len() {
            return Err(ServiceError::InvalidParam);
        }
        buf.copy_from_slice(&self.0[offset..end]);
        Ok(buf.len())
    }
    fn size(&self) -> usize {
        self.0.len()
    }
}

impl FlashRegion for MemFlash {
    fn read(&mut self, offset: u32, buf: &mut [u8]) -> Result<(), ServiceError> {
        let off = offset as usize;
        let end = off
            .checked_add(buf.len())
            .ok_or(ServiceError::InvalidParam)?;
        if end > self.0.len() {
            return Err(ServiceError::InvalidParam);
        }
        buf.copy_from_slice(&self.0[off..end]);
        Ok(())
    }
    fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), ServiceError> {
        let off = offset as usize;
        let end = off
            .checked_add(data.len())
            .ok_or(ServiceError::InvalidParam)?;
        if end > self.0.len() {
            return Err(ServiceError::InvalidParam);
        }
        for (dst, &src) in self.0[off..end].iter_mut().zip(data.iter()) {
            *dst &= src;
        }
        Ok(())
    }
    fn erase(&mut self, offset: u32, length: u32) -> Result<(), ServiceError> {
        let off = offset as usize;
        let len = length as usize;
        if !off.is_multiple_of(SECTOR_SIZE)
            || !len.is_multiple_of(SECTOR_SIZE)
            || off + len > self.0.len()
        {
            return Err(ServiceError::InvalidParam);
        }
        self.0[off..off + len].fill(ERASED_BYTE);
        Ok(())
    }
}

fn test_key() -> SigningKey {
    SigningKey::from_slice(&[0x42; 48]).unwrap()
}

fn test_slot(key: &SigningKey, fw_version: u32, sec_version: u64) -> (Vec<u8>, [u8; 32]) {
    build_slot_image(
        key,
        TEST_FAMILY,
        fw_version,
        sec_version,
        TEST_LOAD_ADDR,
        TEST_SLOT_SIZE,
    )
}

fn ab_fixture() -> (SlotLayout, MemFlash) {
    let layout = SlotLayout::RoAB {
        state_sector_0: 0x0000,
        state_sector_1: 0x1000,
        slot_a: SlotExtent {
            offset: 0x2000,
            size: TEST_SLOT_SIZE as u32,
        },
        slot_b: SlotExtent {
            offset: 0x6000,
            size: TEST_SLOT_SIZE as u32,
        },
    };
    (layout, MemFlash(vec![ERASED_BYTE; 0xa000]))
}

fn test_policy(vk: &[VerificationKey]) -> RootPolicy<'_> {
    RootPolicy {
        image_family: TEST_FAMILY,
        minimum_security_version: 1,
        image_size: TEST_SLOT_SIZE as u64,
        max_directory_size: 0x2000,
        keys: vk,
    }
}

#[test]
fn trial_debits_then_falls_back_to_slot_a_on_exhaustion() {
    let key = test_key();
    let vk = [verification_key(0, &key)];
    let policy = test_policy(&vk);
    let (layout, mut flash) = ab_fixture();
    let sel = SelectorPolicy { provisioned: true };

    let (slot_a, digest_a) = test_slot(&key, 1, 1);
    let (slot_b, digest_b) = test_slot(&key, 2, 1);
    flash.0[0x2000..0x2000 + TEST_SLOT_SIZE].copy_from_slice(&slot_a);
    flash.0[0x6000..0x6000 + TEST_SLOT_SIZE].copy_from_slice(&slot_b);

    let init = SlotStateRecord::initial(Slot::A, Slot::B, 1, 1, &digest_a);
    let trial = init
        .next_trial(Slot::B, Slot::A, 2, 2, 1, &digest_b)
        .unwrap();
    program_record_verified(&mut flash, 0, &trial).unwrap();

    // Boot 1: tries 2 -> 1, boots Slot B in trial mode.
    let mut media_copy = MemFlash(flash.0.clone());
    match select_slot(layout, sel, &mut flash, &media_copy, &policy) {
        SlotDecision::BootRw {
            slot,
            trial_active,
            record,
            ..
        } => {
            assert_eq!(slot, RwSlot::B);
            assert!(trial_active);
            assert_eq!(record.unwrap().tries_left, 1);
        }
        other => panic!("unexpected {other:?}"),
    }

    // Boot 2: tries 1 -> 0, boots Slot B in trial mode.
    media_copy = MemFlash(flash.0.clone());
    match select_slot(layout, sel, &mut flash, &media_copy, &policy) {
        SlotDecision::BootRw {
            slot,
            trial_active,
            record,
            ..
        } => {
            assert_eq!(slot, RwSlot::B);
            assert!(trial_active);
            assert_eq!(record.unwrap().tries_left, 0);
        }
        other => panic!("unexpected {other:?}"),
    }

    // Boot 3: tries == 0 -> exhausted! Falls back to Slot A with UNSUCCESSFUL
    // and records Slot A's own Root digest and versions.
    media_copy = MemFlash(flash.0.clone());
    match select_slot(layout, sel, &mut flash, &media_copy, &policy) {
        SlotDecision::BootRw {
            slot,
            trial_active,
            record,
            ..
        } => {
            assert_eq!(slot, RwSlot::A);
            assert!(!trial_active);
            let rec = record.unwrap();
            assert_eq!(rec.phase, Phase::Stable);
            assert_eq!(rec.fw_version, 1);
            assert_eq!(rec.root_digest, digest_a);
            assert_eq!(rec.last_attempt_ver, 2);
            assert_eq!(rec.last_attempt_status, esrt_status::UNSUCCESSFUL);
        }
        other => panic!("unexpected {other:?}"),
    }

    // Boot 4: subsequent cold boot after fallback must still boot Slot A
    // cleanly as Stable (not bounce to Recovery due to stale trial digest).
    media_copy = MemFlash(flash.0.clone());
    match select_slot(layout, sel, &mut flash, &media_copy, &policy) {
        SlotDecision::BootRw {
            slot,
            trial_active,
            record,
            ..
        } => {
            assert_eq!(slot, RwSlot::A);
            assert!(!trial_active);
            assert_eq!(record.unwrap().phase, Phase::Stable);
        }
        other => panic!("expected Stable Slot A on second boot after fallback, got {other:?}"),
    }
}

#[test]
fn provisioned_blank_journal_boots_the_only_slot_and_asks_for_a_rebuild() {
    let key = test_key();
    let vk = [verification_key(0, &key)];
    let policy = test_policy(&vk);
    let layout = SlotLayout::RoA {
        state_sector_0: 0x0000,
        state_sector_1: 0x1000,
        slot_a: SlotExtent {
            offset: 0x2000,
            size: TEST_SLOT_SIZE as u32,
        },
    };
    let mut flash = MemFlash(vec![ERASED_BYTE; 0x6000]);
    let (slot_a, _) = test_slot(&key, 1, 1);
    flash.0[0x2000..0x2000 + TEST_SLOT_SIZE].copy_from_slice(&slot_a);
    let media_copy = MemFlash(flash.0.clone());

    match select_slot(
        layout,
        SelectorPolicy { provisioned: true },
        &mut flash,
        &media_copy,
        &policy,
    ) {
        SlotDecision::BootRw {
            slot: RwSlot::A,
            record: None,
            journal_rebuild: Some(Slot::Recovery),
            ..
        } => {}
        other => panic!("expected slot A with a journal rebuild, got {other:?}"),
    }
}

#[test]
fn ro_a_falls_back_to_recovery_when_trial_exhausted() {
    let key = test_key();
    let vk = [verification_key(0, &key)];
    let policy = test_policy(&vk);
    let layout = SlotLayout::RoA {
        state_sector_0: 0x0000,
        state_sector_1: 0x1000,
        slot_a: SlotExtent {
            offset: 0x2000,
            size: TEST_SLOT_SIZE as u32,
        },
    };
    let mut flash = MemFlash(vec![ERASED_BYTE; 0x6000]);
    let (slot_a, digest_a) = test_slot(&key, 2, 1);
    flash.0[0x2000..0x2000 + TEST_SLOT_SIZE].copy_from_slice(&slot_a);

    let mut trial = SlotStateRecord::initial(Slot::A, Slot::Recovery, 1, 1, &digest_a)
        .next_trial(Slot::A, Slot::Recovery, 1, 2, 1, &digest_a)
        .unwrap();
    trial.tries_left = 0;
    program_record_verified(&mut flash, 0, &trial).unwrap();

    let media_copy = MemFlash(flash.0.clone());
    match select_slot(
        layout,
        SelectorPolicy { provisioned: true },
        &mut flash,
        &media_copy,
        &policy,
    ) {
        SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot) => {}
        other => panic!("expected recovery, got {other:?}"),
    }
}

#[test]
fn corrupt_journal_boots_identical_slots_and_recovers_on_different_ones() {
    let key = test_key();
    let vk = [verification_key(0, &key)];
    let policy = test_policy(&vk);
    let sel = SelectorPolicy { provisioned: true };
    let (layout, mut flash) = ab_fixture();
    let (slot_v1, _) = test_slot(&key, 1, 1);
    let (slot_v2, _) = test_slot(&key, 2, 1);
    flash.0[0x2000..0x2000 + TEST_SLOT_SIZE].copy_from_slice(&slot_v1);
    flash.0[0x6000..0x6000 + TEST_SLOT_SIZE].copy_from_slice(&slot_v1);
    // A committed cell that is not a valid record: the journal is corrupt.
    flash.0[0..0x80].fill(0x00);

    let media = MemFlash(flash.0.clone());
    match select_slot(layout, sel, &mut flash, &media, &policy) {
        SlotDecision::BootRw {
            slot: RwSlot::A,
            journal_rebuild: Some(Slot::B),
            trial_active: false,
            ..
        } => {}
        other => panic!("expected slot A with peer fallback rebuild, got {other:?}"),
    }

    // Two different images: one of them may be a failed trial candidate, so RO
    // recovery handles it rather than picking either slot blindly.
    flash.0[0x6000..0x6000 + TEST_SLOT_SIZE].copy_from_slice(&slot_v2);
    let media = MemFlash(flash.0.clone());
    match select_slot(layout, sel, &mut flash, &media, &policy) {
        SlotDecision::BootRecovery(RecoveryReason::JournalCorrupt) => {}
        other => panic!("expected recovery with two different slots, got {other:?}"),
    }

    // Only one verifies: boot it without an RW fallback.
    flash.0[0x6000..0x6000 + TEST_SLOT_SIZE].fill(0xff);
    let media = MemFlash(flash.0.clone());
    match select_slot(layout, sel, &mut flash, &media, &policy) {
        SlotDecision::BootRw {
            slot: RwSlot::A,
            journal_rebuild: Some(Slot::Recovery),
            ..
        } => {}
        other => panic!("expected slot A without fallback, got {other:?}"),
    }
}

#[test]
fn floor_pending_with_broken_active_slot_resyncs_from_the_peer() {
    let key = test_key();
    let vk = [verification_key(0, &key)];
    let policy = test_policy(&vk);
    let sel = SelectorPolicy { provisioned: true };
    let (layout, mut flash) = ab_fixture();
    let (slot_v2, digest_v2) = test_slot(&key, 2, 2);
    flash.0[0x6000..0x6000 + TEST_SLOT_SIZE].copy_from_slice(&slot_v2);
    // Slot A, the confirmed copy, lost its Root.
    let floor_pending = SlotStateRecord::initial(Slot::B, Slot::A, 2, 2, &digest_v2)
        .next_syncing()
        .unwrap()
        .next_confirm(true, true)
        .unwrap();
    let floor_pending = SlotStateRecord {
        active_slot: Slot::A,
        fallback_slot: Slot::B,
        ..floor_pending
    };
    program_record_verified(&mut flash, 0, &floor_pending).unwrap();

    let media = MemFlash(flash.0.clone());
    match select_slot(layout, sel, &mut flash, &media, &policy) {
        SlotDecision::BootRw {
            slot: RwSlot::B,
            sync_pending: true,
            record: Some(record),
            ..
        } => {
            assert_eq!(record.phase, Phase::Syncing);
            assert_eq!(record.active_slot, Slot::B);
            assert_eq!(record.sec_version, 2);
        }
        other => panic!("expected Syncing from slot B, got {other:?}"),
    }
    // The Syncing record is what the next boot reads.
    let media = MemFlash(flash.0.clone());
    assert!(matches!(
        select_slot(layout, sel, &mut flash, &media, &policy),
        SlotDecision::BootRw {
            slot: RwSlot::B,
            sync_pending: true,
            ..
        }
    ));
}

#[test]
fn boot_region_validates_rw_handoff_and_rejects_bad_ones() {
    let key = test_key();
    let vk = [verification_key(0, &key)];
    let policy = test_policy(&vk);
    let (layout, mut flash) = ab_fixture();
    let (slot_v1, _) = test_slot(&key, 1, 1);
    flash.0[0x2000..0x2000 + TEST_SLOT_SIZE].copy_from_slice(&slot_v1);
    flash.0[0x6000..0x6000 + TEST_SLOT_SIZE].copy_from_slice(&slot_v1);
    let media = MemFlash(flash.0.clone());
    let SlotDecision::BootRw {
        slot,
        root,
        root_digest,
        ..
    } = select_slot(
        layout,
        SelectorPolicy { provisioned: false },
        &mut flash,
        &media,
        &policy,
    )
    else {
        panic!("expected slot A");
    };
    let handoff = ActiveSlotHandoff::from_decision(
        layout,
        1,
        slot,
        &root,
        root_digest,
        None,
        false,
        false,
        None,
    );

    // Round-trip through write_to_addr / read_from_addr.
    let mut storage = [0u8; core::mem::size_of::<ActiveSlotHandoff>()];
    let addr = storage.as_mut_ptr() as u64;
    // SAFETY: stack buffer covers `ActiveSlotHandoff` bytes.
    unsafe { handoff.write_to_addr(addr) };
    let loaded = unsafe { ActiveSlotHandoff::read_from_addr(addr) }.unwrap();
    assert_eq!(loaded, handoff);

    let flash_base = 0xff80_0000u64;
    let capacity = 0xa000u32;
    let region = BootRegion::from_rw_handoff(loaded, layout, flash_base, capacity).unwrap();
    assert_eq!(region.rw_slot(), Some(RwSlot::A));
    assert_eq!(region.label(), "slot A");
    assert_eq!(
        region.ffs,
        fstart_core::description::Range::new(flash_base + 0x2000, TEST_SLOT_SIZE as u64)
    );

    // Recovery handoff is rejected as an RW slot handoff.
    let recovery =
        ActiveSlotHandoff::from_recovery(layout, RecoveryReason::NoValidRwSlot, 1, 1, None);
    assert!(BootRegion::from_rw_handoff(recovery, layout, flash_base, capacity).is_none());

    // Mismatched layout, bad magic, or bad reserved bytes are rejected.
    let mut bad_magic = loaded;
    bad_magic.magic = *b"NOPE";
    assert!(BootRegion::from_rw_handoff(bad_magic, layout, flash_base, capacity).is_none());

    let mut bad_reserved = loaded;
    bad_reserved.reserved[15] = 1;
    assert!(BootRegion::from_rw_handoff(bad_reserved, layout, flash_base, capacity).is_none());
    let mut bad_flag = loaded;
    bad_flag.tpm_present = 2;
    assert!(BootRegion::from_rw_handoff(bad_flag, layout, flash_base, capacity).is_none());

    let other_layout = SlotLayout::RoA {
        state_sector_0: 0,
        state_sector_1: 0x1000,
        slot_a: SlotExtent {
            offset: 0x2000,
            size: TEST_SLOT_SIZE as u32,
        },
    };
    assert!(BootRegion::from_rw_handoff(loaded, other_layout, flash_base, capacity).is_none());
}
