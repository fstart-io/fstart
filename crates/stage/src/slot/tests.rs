// SPDX-License-Identifier: MIT OR Apache-2.0
//! Slot images from the real FFS builder, and the handoff.

use super::*;
use fstart_core::ffs::{
    Compression, FileType, SegmentFlags, SegmentKind, Signature, VerificationKey,
};
use fstart_ffs::builder::{
    BootRootConfig, FfsImageConfig, InputFile, InputRegion, InputSegment, build_image_with_root,
};
use fstart_ffs::root::{BootstrapRole, ROOT_SIZE, RootPolicy, authenticate_root};
use fstart_ffs::slot_state::ERASED_BYTE;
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

#[test]
fn only_valid_repair_targets_survive_car_teardown() {
    use fstart_core::prolog::{PROLOG_CONFIG_MAGIC, PROLOG_CONFIG_VERSION, PrologConfig};
    use zerocopy::FromZeros;
    let mut config = PrologConfig {
        magic: PROLOG_CONFIG_MAGIC,
        version: PROLOG_CONFIG_VERSION.into(),
        flash_base: 0xff00_0000.into(),
        flash_size: 0x100_0000.into(),
        region_base: 0xff80_0000.into(),
        region_size: 0x400000.into(),
        body_offset: 0x1000.into(),
        body_size: 0x20000.into(),
        body_entry: 0x1000000.into(),
        tables_base: 0xfe0000.into(),
        prolog_ram_size: 0x10000.into(),
        ..PrologConfig::new_zeroed()
    };
    let slot_a = SlotExtent {
        offset: 0,
        size: 0x400000,
    };
    let slot_b = SlotExtent {
        offset: 0x400000,
        ..slot_a
    };
    for layout in [
        SlotLayout::RoA { slot_a },
        SlotLayout::RoAB { slot_a, slot_b },
    ] {
        SlotLayout::encode_into_prolog(Some(layout), &mut config);
        assert!(config.is_valid());
        let ro = fstart_core::description::Range::new(
            config.region_base.get(),
            config.region_size.get(),
        );
        let handoff = ActiveSlotHandoff::from_recovery(layout, 3, 1, 7);
        for replace in [RwSlot::A, RwSlot::B] {
            for reason in [
                RecoveryReason::NoValidRwSlot { replace },
                RecoveryReason::Requested { replace },
            ] {
                let region = BootRegion::recovery(ro, handoff, reason);
                let mut bytes = region.encode().unwrap();
                let valid = layout.extent(replace.as_slot()).is_some();
                assert_eq!(BootRegion::decode(&bytes, &config), valid.then_some(region));
                bytes[RECORD_SIZE - 1] = 0x80;
                assert!(BootRegion::decode(&bytes, &config).is_none());
            }
        }
    }
}

#[test]
fn boot_region_validates_rw_handoff_and_rejects_bad_ones() {
    let key = test_key();
    let extent = |offset| SlotExtent {
        offset,
        size: TEST_SLOT_SIZE as u32,
    };
    let layout = SlotLayout::RoAB {
        slot_a: extent(0x2000),
        slot_b: extent(0x6000),
    };
    let (image, digest) = test_slot(&key, 1, 1);
    let keys = [verification_key(0, &key)];
    let policy = RootPolicy {
        image_family: TEST_FAMILY,
        minimum_security_version: 1,
        image_size: TEST_SLOT_SIZE as u64,
        max_directory_size: 0x2000,
        keys: &keys,
    };
    let root = authenticate_root(&policy, &image[..ROOT_SIZE]).unwrap();
    let handoff = ActiveSlotHandoff::from_decision(layout, 1, RwSlot::A, &root, digest, false);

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
    let recovery = ActiveSlotHandoff::from_recovery(layout, 1, 1, 0);
    assert!(BootRegion::from_rw_handoff(recovery, layout, flash_base, capacity).is_none());

    // Mismatched layout, bad magic, another version or a bad flag are rejected.
    let mut bad_magic = loaded;
    bad_magic.magic = *b"NOPE";
    assert!(BootRegion::from_rw_handoff(bad_magic, layout, flash_base, capacity).is_none());

    for version in [HANDOFF_VERSION - 1, HANDOFF_VERSION + 1] {
        let other = ActiveSlotHandoff { version, ..loaded };
        assert!(BootRegion::from_rw_handoff(other, layout, flash_base, capacity).is_none());
    }
    let mut bad_trial = loaded;
    bad_trial.trial_active = 2;
    assert!(BootRegion::from_rw_handoff(bad_trial, layout, flash_base, capacity).is_none());

    let other_layout = SlotLayout::RoA {
        slot_a: SlotExtent {
            offset: 0x2000,
            size: TEST_SLOT_SIZE as u32,
        },
    };
    assert!(BootRegion::from_rw_handoff(loaded, other_layout, flash_base, capacity).is_none());
}
