// SPDX-License-Identifier: MIT OR Apache-2.0
//! RO selector tests: example-based cases.

use super::*;
use ed25519_dalek::{Signer, SigningKey};
use fstart_core::ffs::VerificationKey;
use fstart_core::services::ServiceError;
use fstart_ffs::root::{DirectoryRef, ROOT_SIZE, Root, SIGNED_SIZE};
use fstart_ffs::slot_state::{ERASED_BYTE, SECTOR_SIZE, esrt_status};
use std::vec;
use std::vec::Vec;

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

fn signed_root(key: &SigningKey, fw_version: u32, sec_version: u64) -> ([u8; ROOT_SIZE], [u8; 32]) {
    let mut root = Root {
        security_version: sec_version,
        fw_version,
        image_family: *b"TEST-BOARD-00001",
        key_id: 0,
        descriptors: [None, None],
        directory: DirectoryRef {
            offset: ROOT_SIZE as u64,
            size: 64,
            digest: [0xaa; 32],
        },
        signature: [0; 64],
    };
    let unsigned = root.encode();
    root.signature = key.sign(&unsigned[..SIGNED_SIZE]).to_bytes();
    let bytes = root.encode();
    let digest = fstart_crypto::digest::hash_sha256(&bytes);
    (bytes, digest)
}

#[test]
fn trial_debits_then_falls_back_to_slot_a_on_exhaustion() {
    let key = SigningKey::from_bytes(&[0x42; 32]);
    let vk = [VerificationKey::ed25519(0, key.verifying_key().to_bytes())];
    let policy = RootPolicy {
        image_family: *b"TEST-BOARD-00001",
        minimum_security_version: 1,
        image_size: 0x4000,
        max_directory_size: 0x2000,
        keys: &vk,
    };
    let layout = SlotLayout::RoAB {
        state_sector_0: 0x0000,
        state_sector_1: 0x1000,
        slot_a: SlotExtent {
            offset: 0x2000,
            size: 0x4000,
        },
        slot_b: SlotExtent {
            offset: 0x6000,
            size: 0x4000,
        },
    };
    let sel = SelectorPolicy { provisioned: true };

    let mut flash = MemFlash(vec![ERASED_BYTE; 0xa000]);
    let (root_a, digest_a) = signed_root(&key, 1, 1);
    let (root_b, digest_b) = signed_root(&key, 2, 1);
    flash.0[0x2000..0x2000 + ROOT_SIZE].copy_from_slice(&root_a);
    flash.0[0x6000..0x6000 + ROOT_SIZE].copy_from_slice(&root_b);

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
            assert_eq!(slot, Slot::B);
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
            assert_eq!(slot, Slot::B);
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
            assert_eq!(slot, Slot::A);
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
            assert_eq!(slot, Slot::A);
            assert!(!trial_active);
            assert_eq!(record.unwrap().phase, Phase::Stable);
        }
        other => panic!("expected Stable Slot A on second boot after fallback, got {other:?}"),
    }
}

#[test]
fn provisioned_blank_journal_boots_the_only_slot_and_asks_for_a_rebuild() {
    let key = SigningKey::from_bytes(&[0x42; 32]);
    let vk = [VerificationKey::ed25519(0, key.verifying_key().to_bytes())];
    let policy = RootPolicy {
        image_family: *b"TEST-BOARD-00001",
        minimum_security_version: 1,
        image_size: 0x4000,
        max_directory_size: 0x2000,
        keys: &vk,
    };
    let layout = SlotLayout::RoA {
        state_sector_0: 0x0000,
        state_sector_1: 0x1000,
        slot_a: SlotExtent {
            offset: 0x2000,
            size: 0x4000,
        },
    };
    let mut flash = MemFlash(vec![ERASED_BYTE; 0x6000]);
    let (root_a, _) = signed_root(&key, 1, 1);
    flash.0[0x2000..0x2000 + ROOT_SIZE].copy_from_slice(&root_a);
    let media_copy = MemFlash(flash.0.clone());

    match select_slot(
        layout,
        SelectorPolicy { provisioned: true },
        &mut flash,
        &media_copy,
        &policy,
    ) {
        SlotDecision::BootRw {
            slot: Slot::A,
            record: None,
            journal_rebuild: Some(Slot::Recovery),
            ..
        } => {}
        other => panic!("expected slot A with a journal rebuild, got {other:?}"),
    }
}

#[test]
fn ro_a_falls_back_to_recovery_when_trial_exhausted() {
    let key = SigningKey::from_bytes(&[0x42; 32]);
    let vk = [VerificationKey::ed25519(0, key.verifying_key().to_bytes())];
    let policy = RootPolicy {
        image_family: *b"TEST-BOARD-00001",
        minimum_security_version: 1,
        image_size: 0x4000,
        max_directory_size: 0x2000,
        keys: &vk,
    };
    let layout = SlotLayout::RoA {
        state_sector_0: 0x0000,
        state_sector_1: 0x1000,
        slot_a: SlotExtent {
            offset: 0x2000,
            size: 0x4000,
        },
    };
    let mut flash = MemFlash(vec![ERASED_BYTE; 0x6000]);
    let (root_a, digest_a) = signed_root(&key, 2, 1);
    flash.0[0x2000..0x2000 + ROOT_SIZE].copy_from_slice(&root_a);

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

fn ab_fixture(key: &SigningKey) -> (SlotLayout, MemFlash) {
    let _ = key;
    let layout = SlotLayout::RoAB {
        state_sector_0: 0x0000,
        state_sector_1: 0x1000,
        slot_a: SlotExtent {
            offset: 0x2000,
            size: 0x4000,
        },
        slot_b: SlotExtent {
            offset: 0x6000,
            size: 0x4000,
        },
    };
    (layout, MemFlash(vec![ERASED_BYTE; 0xa000]))
}

fn test_policy(vk: &[VerificationKey]) -> RootPolicy<'_> {
    RootPolicy {
        image_family: *b"TEST-BOARD-00001",
        minimum_security_version: 1,
        image_size: 0x4000,
        max_directory_size: 0x2000,
        keys: vk,
    }
}

#[test]
fn corrupt_journal_boots_identical_slots_and_halts_on_different_ones() {
    let key = SigningKey::from_bytes(&[0x42; 32]);
    let vk = [VerificationKey::ed25519(0, key.verifying_key().to_bytes())];
    let policy = test_policy(&vk);
    let sel = SelectorPolicy { provisioned: true };
    let (layout, mut flash) = ab_fixture(&key);
    let (root_v1, _) = signed_root(&key, 1, 1);
    let (root_v2, _) = signed_root(&key, 2, 1);
    flash.0[0x2000..0x2000 + ROOT_SIZE].copy_from_slice(&root_v1);
    flash.0[0x6000..0x6000 + ROOT_SIZE].copy_from_slice(&root_v1);
    // A committed cell that is not a valid record: the journal is corrupt.
    flash.0[0..0x80].fill(0x00);

    let media = MemFlash(flash.0.clone());
    match select_slot(layout, sel, &mut flash, &media, &policy) {
        SlotDecision::BootRw {
            slot: Slot::A,
            journal_rebuild: Some(Slot::B),
            trial_active: false,
            ..
        } => {}
        other => panic!("expected slot A with peer fallback rebuild, got {other:?}"),
    }

    // Two different images: one of them may be a failed trial candidate.
    flash.0[0x6000..0x6000 + ROOT_SIZE].copy_from_slice(&root_v2);
    let media = MemFlash(flash.0.clone());
    match select_slot(layout, sel, &mut flash, &media, &policy) {
        SlotDecision::BootRecovery(RecoveryReason::JournalCorrupt) => {}
        other => panic!("expected recovery with two different slots, got {other:?}"),
    }

    // Only one verifies: boot it without an RW fallback.
    flash.0[0x6000..0x6000 + ROOT_SIZE].fill(0xff);
    let media = MemFlash(flash.0.clone());
    match select_slot(layout, sel, &mut flash, &media, &policy) {
        SlotDecision::BootRw {
            slot: Slot::A,
            journal_rebuild: Some(Slot::Recovery),
            ..
        } => {}
        other => panic!("expected slot A without fallback, got {other:?}"),
    }
}

#[test]
fn floor_pending_with_broken_active_slot_resyncs_from_the_peer() {
    let key = SigningKey::from_bytes(&[0x42; 32]);
    let vk = [VerificationKey::ed25519(0, key.verifying_key().to_bytes())];
    let policy = test_policy(&vk);
    let sel = SelectorPolicy { provisioned: true };
    let (layout, mut flash) = ab_fixture(&key);
    let (root_v2, digest_v2) = signed_root(&key, 2, 2);
    flash.0[0x6000..0x6000 + ROOT_SIZE].copy_from_slice(&root_v2);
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
            slot: Slot::B,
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
            slot: Slot::B,
            sync_pending: true,
            ..
        }
    ));
}
