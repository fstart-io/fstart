// SPDX-License-Identifier: MIT OR Apache-2.0
//! Power-cut injection over a whole update lifecycle.
//!
//! A board runs the RO stage ([`run`]) and the RW journal operations
//! (`fstart_ffs::slot_state`) boot after boot through: factory TPM
//! provisioning, install of v2 (security update), its trial, confirmation,
//! sync and floor advance, install of a broken v3 whose trial is exhausted
//! and falls back, and install of v4 after that recovery. The flash fails at
//! the N-th program or erase, for every N, either tearing the operation or
//! completing it and losing power right after. Every boot after that must:
//!
//! - boot a slot RO authenticated, or halt for a documented reason (none is
//!   expected here);
//! - never lower the TPM floor;
//! - never boot the exhausted v3 again once its failure was recorded, nor
//!   more often than its trial budget;
//! - and the lifecycle must still finish: v4 confirmed, floor at v4's
//!   security version.

use super::*;
use crate::boot::{LoadError, MemoryPolicy, MemoryWindow};
use crate::root::SliceBootMedia;
use ed25519_dalek::{Signer, SigningKey};
use fstart_core::ffs::trust::TrustBlock;
use fstart_core::ffs::{Compression, VerificationKey};
use fstart_core::services::{BootMedia, FlashRegion, ServiceError};
use fstart_driver_tpm::tpm20::nv_attr;
use fstart_driver_tpm::{Error as TpmError, Transport};
use fstart_ffs::root::{
    BootstrapDescriptor, BootstrapRole, DirectoryRef, ROOT_SIZE, Root, SIGNED_SIZE,
};
use fstart_ffs::slot_state::{
    DEFAULT_TRIAL_ATTEMPTS, ERASED_BYTE, Phase, RECORDS_PER_SECTOR, SECTOR_SIZE, ScanStatus, Slot,
    SlotExtent, SlotLayout, begin_install, commit_trial, confirm_trial_and_sync, esrt_status,
    scan_journal,
};
use std::vec;
use std::vec::Vec;
use zerocopy::IntoBytes;

const NV_INDEX: u32 = tpm20::ROLLBACK_NV_INDEX;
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

/// A TPM 2.0 holding the platform rollback-floor NV index, answering the
/// commands RO sends. NV survives reboots; the write lock and startup do
/// not.
#[derive(Default)]
struct MockTpm {
    defined: bool,
    written: bool,
    locked: bool,
    started: bool,
    floor: u64,
    /// Every value ever written, to check the floor never decreases.
    writes: Vec<u64>,
}

impl MockTpm {
    fn reboot(&mut self) {
        self.locked = false;
        self.started = false;
    }
}

fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

impl Transport for MockTpm {
    fn transmit(&mut self, command: &[u8], response: &mut [u8]) -> Result<usize, TpmError> {
        const ST_NO_SESSIONS: u16 = 0x8001;
        const ST_SESSIONS: u16 = 0x8002;
        // Empty password session response: nonce, attributes, hmac.
        const SESSION: [u8; 5] = [0, 0, 1, 0, 0];
        let code = be32(command, 6);
        let mut body: Vec<u8> = Vec::new();
        let mut tag = ST_NO_SESSIONS;
        // Parameters after the two handles and the authorization area.
        let params = || 22 + be32(command, 18) as usize;
        let rc: u32 = match code {
            0x144 => {
                let rc = if self.started { 0x100 } else { 0 };
                self.started = true;
                rc
            }
            0x143 => 0,
            0x169 => {
                assert_eq!(be32(command, 10), NV_INDEX);
                if !self.defined {
                    0x18B
                } else {
                    let mut attributes = nv_attr::ROLLBACK_FLOOR;
                    if self.written {
                        attributes |= nv_attr::WRITTEN;
                    }
                    if self.locked {
                        attributes |= nv_attr::WRITELOCKED;
                    }
                    body.extend_from_slice(&14u16.to_be_bytes());
                    body.extend_from_slice(&NV_INDEX.to_be_bytes());
                    body.extend_from_slice(&0x000Bu16.to_be_bytes());
                    body.extend_from_slice(&attributes.to_be_bytes());
                    body.extend_from_slice(&0u16.to_be_bytes());
                    body.extend_from_slice(&8u16.to_be_bytes());
                    body.extend_from_slice(&0u16.to_be_bytes());
                    0
                }
            }
            0x14E => {
                tag = ST_SESSIONS;
                if !self.defined {
                    0x18B
                } else if !self.written {
                    0x14A
                } else {
                    body.extend_from_slice(&10u32.to_be_bytes());
                    body.extend_from_slice(&8u16.to_be_bytes());
                    body.extend_from_slice(&self.floor.to_le_bytes());
                    body.extend_from_slice(&SESSION);
                    0
                }
            }
            0x137 => {
                tag = ST_SESSIONS;
                let at = params();
                let len = be16(command, at) as usize;
                let data: [u8; 8] = command[at + 2..at + 2 + len].try_into().unwrap();
                let value = u64::from_le_bytes(data);
                if !self.defined {
                    0x18B
                } else if self.locked {
                    0x148
                } else {
                    if let Some(&last) = self.writes.last() {
                        assert!(value >= last, "TPM floor decreased from {last} to {value}");
                    }
                    self.writes.push(value);
                    self.floor = value;
                    self.written = true;
                    body.extend_from_slice(&0u32.to_be_bytes());
                    body.extend_from_slice(&SESSION);
                    0
                }
            }
            0x138 => {
                tag = ST_SESSIONS;
                self.locked = true;
                body.extend_from_slice(&0u32.to_be_bytes());
                body.extend_from_slice(&SESSION);
                0
            }
            0x12A => {
                tag = ST_SESSIONS;
                if self.defined {
                    0x14C
                } else {
                    self.defined = true;
                    self.written = false;
                    body.extend_from_slice(&0u32.to_be_bytes());
                    body.extend_from_slice(&SESSION);
                    0
                }
            }
            other => panic!("unexpected TPM command {other:#x}"),
        };
        if rc != 0 {
            body.clear();
        }
        let len = 10 + body.len();
        response[..2].copy_from_slice(&tag.to_be_bytes());
        response[2..6].copy_from_slice(&(len as u32).to_be_bytes());
        response[6..10].copy_from_slice(&rc.to_be_bytes());
        response[10..len].copy_from_slice(&body);
        Ok(len)
    }

    fn wait_ms(&mut self, _: u32) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Image {
    fw: u32,
    sec: u64,
    /// RW crashes before confirming a trial of this image.
    broken: bool,
}

/// A signed slot image whose mainstage loads into [`WINDOW`].
fn slot_image(key: &SigningKey, image: Image) -> (Vec<u8>, [u8; 32]) {
    let stage: Vec<u8> = (0..256u32).map(|i| (i as u8) ^ (image.fw as u8)).collect();
    let stage_offset = 2 * ROOT_SIZE as u64;
    let digest = fstart_crypto::digest::hash_sha256(&stage);
    let mut root = Root {
        security_version: image.sec,
        fw_version: image.fw,
        image_family: FAMILY,
        key_id: 0,
        descriptors: [
            Some(BootstrapDescriptor {
                role: BootstrapRole::Mainstage,
                compression: Compression::None,
                offset: stage_offset,
                stored_size: stage.len() as u64,
                loaded_size: stage.len() as u64,
                load_addr: WINDOW.start,
                entry_offset: 0,
                scratch_size: 0,
                stored_digest: digest,
                loaded_digest: digest,
            }),
            None,
        ],
        directory: DirectoryRef {
            offset: ROOT_SIZE as u64,
            size: 64,
            digest: [0x55; 32],
        },
        signature: [0; 64],
    };
    let unsigned = root.encode();
    root.signature = key.sign(&unsigned[..SIGNED_SIZE]).to_bytes();
    let root_bytes = root.encode();
    let mut out = vec![ERASED_BYTE; SLOT_SIZE as usize];
    out[..ROOT_SIZE].copy_from_slice(&root_bytes);
    out[stage_offset as usize..stage_offset as usize + stage.len()].copy_from_slice(&stage);
    (out, fstart_crypto::digest::hash_sha256(&root_bytes))
}

struct Board {
    flash: FaultFlash,
    tpm: MockTpm,
    trust: TrustBlock,
    policy: RoPolicy,
}

impl Board {
    /// A board fresh from the factory (`used == 0`: first journal record, TPM
    /// floor undefined) or one whose journal already holds `used` records
    /// in its first sector (TPM floor provisioned).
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
        let mut tpm = MockTpm::default();
        if used > 0 {
            tpm.defined = true;
            tpm.written = true;
            tpm.floor = 1;
        }
        let mut trust = TrustBlock::placeholder();
        trust.image_family = FAMILY;
        trust.keys[0] = VerificationKey::ed25519(0, key.verifying_key().to_bytes());
        trust.set_key_count(1);
        trust.set_minimum_security_version(1);
        Self {
            flash: FaultFlash {
                data,
                ops: 0,
                cut: None,
                dead: false,
            },
            tpm,
            trust,
            policy: RoPolicy {
                flash_capacity: FLASH_SIZE as u32,
                provisioned: true,
                tpm: TpmFloorPolicy::OptionalHeader {
                    provision: true,
                    halt_on_removal: true,
                },
                rollback_nv_index: NV_INDEX,
                stage_role: BootstrapRole::Mainstage,
                stage_window: WINDOW,
            },
        }
    }

    fn reboot(&mut self) {
        self.flash.dead = false;
        self.tpm.reboot();
    }

    fn ro(&mut self) -> Result<RoBoot<()>, Halt> {
        self.ro_with_tpm(true)
    }

    fn ro_with_tpm(&mut self, tpm_attached: bool) -> Result<RoBoot<()>, Halt> {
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
            LAYOUT,
            &self.trust,
            &self.policy,
            &mut self.flash,
            &media,
            tpm_attached.then_some(&mut self.tpm),
            &mut load,
        )
    }

    fn record(&self) -> Option<SlotStateRecord> {
        let (s0, s1) = LAYOUT.state_sectors();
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
        let target = ctx.running_slot.other_rw().unwrap();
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
        let extent = LAYOUT.extent(target).unwrap();
        self.flash.erase(extent.offset, extent.size)?;
        self.flash.program(extent.offset, image)?;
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

fn lifecycle(cut: Option<(usize, Cut)>, used: usize) -> Outcome {
    let key = SigningKey::from_bytes(&[0x5a; 32]);
    let (v1, v1_digest) = slot_image(&key, V1);
    let goals: Vec<(Image, Vec<u8>, [u8; 32])> = GOALS
        .iter()
        .map(|&g| {
            let (bytes, digest) = slot_image(&key, g);
            (g, bytes, digest)
        })
        .collect();
    let known =
        |digest: &[u8; 32]| *digest == v1_digest || goals.iter().any(|(_, _, d)| d == digest);
    let broken = goals.iter().find(|(g, _, _)| g.broken).unwrap();

    let mut board = Board::factory(&key, &v1, &v1_digest, used);
    board.flash.cut = cut;
    let mut goal = 0;
    let mut broken_boots = 0;
    let mut broken_retired = false;
    let mut boots = 0;
    let mut cut_hit = false;

    while goal < goals.len() {
        boots += 1;
        assert!(
            boots < 60,
            "lifecycle stuck (cut {cut:?}, used {used}) at goal {goal}"
        );
        cut_hit |= board.flash.dead;
        board.reboot();

        let boot = match board.ro() {
            Ok(boot) => boot,
            Err(Halt(reason)) => panic!("RO halted ({reason}) after cut {cut:?}, used {used}"),
        };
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

        let trust_bytes: [u8; fstart_core::ffs::trust::TRUST_SIZE] =
            board.trust.as_bytes().try_into().unwrap();
        let mut ctx = boot
            .handoff(LAYOUT, trust_bytes, 0)
            .trial_confirm()
            .unwrap();
        // The broken image crashes before RW confirms its trial.
        if ctx.trial_active && boot.root_digest == broken.2 {
            continue;
        }
        if confirm_trial_and_sync(&mut board.flash, &mut ctx).is_err() {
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

        let (meta, image, digest) = &goals[goal];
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

    // Let RO finish any floor work the last confirmation left.
    for _ in 0..4 {
        cut_hit |= board.flash.dead;
        board.reboot();
        let boot = board.ro().expect("final boot");
        assert_eq!(boot.root_digest, goals[goals.len() - 1].2);
        if board.flash.dead {
            continue;
        }
        let trust_bytes: [u8; fstart_core::ffs::trust::TRUST_SIZE] =
            board.trust.as_bytes().try_into().unwrap();
        let mut ctx = boot
            .handoff(LAYOUT, trust_bytes, 0)
            .trial_confirm()
            .unwrap();
        if confirm_trial_and_sync(&mut board.flash, &mut ctx).is_err() {
            assert!(board.flash.dead);
        }
    }
    let last = &goals[goals.len() - 1];
    let record = board.record().unwrap();
    assert_eq!(record.phase, Phase::Stable, "cut {cut:?}");
    assert_eq!(record.root_digest, last.2);
    assert!(record.is_tpm_enrolled());
    assert_eq!(board.tpm.floor, last.0.sec, "cut {cut:?}");
    assert!(broken_retired);
    Outcome {
        ops: board.flash.ops,
        boots,
        cut_hit: cut_hit || board.flash.dead,
    }
}

#[test]
fn lifecycle_without_faults_installs_falls_back_and_advances_the_floor() {
    let outcome = lifecycle(None, 0);
    // v2: install, trial, confirm; v3: install, three failed trials, the
    // fallback; v4: install, trial, confirm.
    assert!(outcome.boots >= 9 && outcome.ops > 20, "{outcome:?}");
}

#[test]
fn power_cut_at_every_flash_operation_recovers() {
    // Every starting fill of the first journal sector, so the trial and
    // floor reservations meet the sector end at every distance.
    for used in 0..RECORDS_PER_SECTOR {
        let total = lifecycle(None, used).ops;
        for at in 0..total {
            for kind in [Cut::Torn, Cut::After] {
                let outcome = lifecycle(Some((at, kind)), used);
                assert!(outcome.cut_hit, "cut {at} never fired (used {used})");
            }
        }
    }
}

#[test]
fn late_tpm_enrollment_uses_lowest_authentic_slot_floor() {
    let key = SigningKey::from_bytes(&[0x5a; 32]);
    let (v1, v1_digest) = slot_image(&key, V1);
    let v2_meta = Image {
        fw: 2,
        sec: 2,
        broken: false,
    };
    let (v2, v2_digest) = slot_image(&key, v2_meta);

    // Boot and complete an A -> B update WITHOUT a TPM attached so seq > 1,
    // Slot A holds v1 (sec=1), Slot B holds v2 (sec=2), and tpm_enrolled == false.
    let mut board = Board::factory(&key, &v1, &v1_digest, 0);
    let boot1 = board.ro_with_tpm(false).expect("boot1 without TPM");
    assert!(!boot1.tpm_present);
    let trust_bytes: [u8; fstart_core::ffs::trust::TRUST_SIZE] =
        board.trust.as_bytes().try_into().unwrap();
    let ctx1 = boot1
        .handoff(LAYOUT, trust_bytes, 0)
        .trial_confirm()
        .unwrap();
    assert!(board.install(&ctx1, &v2, &v2_digest, v2_meta).unwrap());

    board.reboot();
    let boot2 = board.ro_with_tpm(false).expect("trial boot without TPM");
    assert_eq!(boot2.slot, Slot::B);
    let mut ctx2 = boot2
        .handoff(LAYOUT, trust_bytes, 0)
        .trial_confirm()
        .unwrap();
    confirm_trial_and_sync(&mut board.flash, &mut ctx2).unwrap();

    let rec_before = board.record().unwrap();
    assert!(rec_before.seq > 1);
    assert_eq!(rec_before.phase, Phase::Stable);
    assert!(!rec_before.is_tpm_enrolled());

    // Now plug in a fresh, unprovisioned TPM. RO must enroll it rather than
    // halting on `seq != 1`, and must pick min(Slot A=1, Slot B=2) = 1 so the
    // valid Slot A fallback is not orphaned.
    board.reboot();
    let boot3 = board.ro_with_tpm(true).expect("late TPM enrollment boot");
    assert!(boot3.tpm_present);
    assert_eq!(boot3.slot, Slot::B);
    assert_eq!(boot3.tpm_floor, 1);
    assert_eq!(board.tpm.floor, 1);
    let rec_after = board.record().unwrap();
    assert!(rec_after.is_tpm_enrolled());

    // Once enrolled, removing the TPM must halt fail-closed.
    board.reboot();
    assert_eq!(
        board.ro_with_tpm(false).unwrap_err(),
        Halt("TPM enrolled in SLOT_STATE but none answered")
    );

    // Replacing the enrolled TPM with an unprovisioned one must also halt.
    board.tpm = MockTpm::default();
    board.reboot();
    assert_eq!(
        board.ro_with_tpm(true).unwrap_err(),
        Halt("TPM rollback NV index undefined on provisioned device")
    );
}

#[test]
fn disabled_tpm_policy_skips_tpm_even_when_present() {
    let key = SigningKey::from_bytes(&[0x5a; 32]);
    let (v1, v1_digest) = slot_image(&key, V1);
    let mut board = Board::factory(&key, &v1, &v1_digest, 0);
    board.policy.tpm = TpmFloorPolicy::Disabled;

    let boot = board.ro_with_tpm(true).expect("boot with TPM disabled");
    assert!(!boot.tpm_present);
    assert!(!board.tpm.defined);
    assert!(!board.record().unwrap().is_tpm_enrolled());
}

#[test]
fn removable_header_tpm_allows_removal_when_settled_but_required_halts() {
    let key = SigningKey::from_bytes(&[0x5a; 32]);
    let (v1, v1_digest) = slot_image(&key, V1);
    let mut board = Board::factory(&key, &v1, &v1_digest, 0);
    board.policy.tpm = TpmFloorPolicy::OptionalHeader {
        provision: true,
        halt_on_removal: false,
    };

    // Enroll a header TPM on first boot.
    let boot1 = board.ro_with_tpm(true).expect("boot1 with header TPM");
    assert!(boot1.tpm_present);
    assert!(board.record().unwrap().is_tpm_enrolled());

    // Unplugging the removable header TPM when settled warns and falls back to RO minimum.
    board.reboot();
    let boot2 = board
        .ro_with_tpm(false)
        .expect("settled boot after removing optional header TPM");
    assert!(!boot2.tpm_present);
    assert_eq!(boot2.tpm_floor, 0);

    // On a board with a Required (soldered/always-present) TPM, absence always halts.
    board.policy.tpm = TpmFloorPolicy::Required { provision: true };
    board.reboot();
    assert_eq!(
        board.ro_with_tpm(false).unwrap_err(),
        Halt("required FIFO TPM 2.0 absent")
    );
}

#[test]
fn verify_stage_digest_rejects_tampered_bytes() {
    let key = SigningKey::from_bytes(&[0x77; 32]);
    let (mut slot_bytes, _) = slot_image(&key, V1);
    let root = Root::parse(&slot_bytes[..ROOT_SIZE]).expect("valid root");
    let desc = root.descriptors[0].expect("mainstage descriptor");

    let good_media = fstart_core::services::boot_media::SliceMedia::new(&slot_bytes);
    assert!(verify_stage_digest(&good_media, &desc).is_ok());

    // Flip one byte inside the stage while leaving the signed Root intact.
    slot_bytes[desc.offset as usize + 17] ^= 0xff;
    let bad_media = fstart_core::services::boot_media::SliceMedia::new(&slot_bytes);
    assert_eq!(
        verify_stage_digest(&bad_media, &desc),
        Err(LoadError::StoredDigest)
    );
}
