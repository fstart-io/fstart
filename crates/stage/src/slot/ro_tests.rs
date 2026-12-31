// SPDX-License-Identifier: MIT OR Apache-2.0
//! Power-cut injection and RO fallback tests over real FFS-built slot images.

use super::super::tests::{build_slot_image, verification_key};
use super::*;
use crate::boot::{LoadError, MemoryPolicy, MemoryWindow};
use crate::root::SliceBootMedia;
use fstart_core::ffs::trust::TrustBlock;
use fstart_core::services::{BootMedia, FlashRegion, ServiceError};
use fstart_driver_tpm::tpm20::nv_attr;
use fstart_driver_tpm::{Error as TpmError, Transport};
use fstart_ffs::mark;
use fstart_ffs::root::{BootstrapDescriptor, ROOT_SIZE};
use fstart_ffs::slot_state::{
    DEFAULT_TRIAL_ATTEMPTS, ERASED_BYTE, Phase, RECORDS_PER_SECTOR, SECTOR_SIZE, ScanStatus, Slot,
    SlotExtent, SlotLayout, begin_install, commit_trial, confirm_trial, esrt_status,
    program_record_verified, scan_journal,
};
use p384::ecdsa::SigningKey;
use std::vec;
use std::vec::Vec;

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

/// What goes wrong at the N-th TPM command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TpmFault {
    /// Power fails before the TPM gets the command.
    CutBefore,
    /// The TPM carries it out, then power fails.
    CutAfter,
    /// The TPM carries it out, only the answer is lost.
    AnswerLost,
}

/// A TPM 2.0 holding the platform rollback-floor NV index, answering the
/// commands RO sends. NV survives reboots; startup, the write lock and the
/// state of the platform hierarchy do not.
#[derive(Default)]
struct MockTpm {
    defined: bool,
    written: bool,
    locked: bool,
    started: bool,
    platform_off: bool,
    floor: u64,
    /// Every value ever written, to check the floor never decreases.
    writes: Vec<u64>,
    /// What the index was defined with.
    attributes: u32,
    /// Too many wrong passwords: only an index without DA protection can be
    /// read.
    lockout: bool,
    /// The locality is given up.
    released: bool,
    /// It answers like a TPM 1.2.
    tpm12: bool,
    /// This command fails.
    failing: Option<u32>,
    commands: usize,
    fault: Option<(usize, TpmFault)>,
    dead: bool,
}

impl MockTpm {
    fn with_floor(floor: u64) -> Self {
        Self {
            defined: true,
            written: true,
            attributes: nv_attr::ROLLBACK_FLOOR,
            floor,
            ..Self::default()
        }
    }

    fn reboot(&mut self) {
        self.locked = false;
        self.started = false;
        self.platform_off = false;
        self.dead = false;
    }

    /// Nothing that runs after RO can change the floor.
    fn is_sealed(&self) -> bool {
        self.locked && self.platform_off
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
        let at = self.commands;
        self.commands += 1;
        self.released = false;
        let fault = self
            .fault
            .filter(|fault| fault.0 == at)
            .map(|fault| fault.1);
        if self.dead || fault == Some(TpmFault::CutBefore) {
            self.dead = true;
            return Err(TpmError::Timeout);
        }
        let answer = self.answer(command, response);
        self.dead = fault == Some(TpmFault::CutAfter);
        fault.map_or(answer, |_| Err(TpmError::Timeout))
    }

    fn wait_ms(&mut self, _: u32) {}

    fn release(&mut self) {
        self.released = true;
    }
}

impl MockTpm {
    fn answer(&mut self, command: &[u8], response: &mut [u8]) -> Result<usize, TpmError> {
        const ST_NO_SESSIONS: u16 = 0x8001;
        const ST_SESSIONS: u16 = 0x8002;
        // Empty password session response: nonce, attributes, hmac.
        const SESSION: [u8; 5] = [0, 0, 1, 0, 0];
        let code = be32(command, 6);
        let mut body: Vec<u8> = Vec::new();
        let mut tag = ST_NO_SESSIONS;
        // Parameters after the two handles and the authorization area.
        let params = || 22 + be32(command, 18) as usize;
        let platform = |tpm: &Self| if tpm.platform_off { 0x185 } else { 0 };
        let rc: u32 = match code {
            _ if self.tpm12 => {
                tag = 0x00C4;
                0x1E
            }
            _ if self.failing == Some(code) => 0x101,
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
                    let mut attributes = self.attributes;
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
                } else if self.lockout && self.attributes & nv_attr::NO_DA == 0 {
                    0x921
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
                if platform(self) != 0 {
                    platform(self)
                } else if !self.defined {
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
                self.locked |= !self.platform_off;
                body.extend_from_slice(&0u32.to_be_bytes());
                body.extend_from_slice(&SESSION);
                platform(self)
            }
            0x121 => {
                tag = ST_SESSIONS;
                let rc = platform(self);
                self.platform_off = true;
                body.extend_from_slice(&0u32.to_be_bytes());
                body.extend_from_slice(&SESSION);
                rc
            }
            0x12A => {
                tag = ST_SESSIONS;
                if platform(self) != 0 {
                    platform(self)
                } else if self.defined {
                    0x14C
                } else {
                    self.defined = true;
                    self.written = false;
                    // After the empty password: size, index, name algorithm.
                    self.attributes = be32(command, 27 + 2 + 2 + 4 + 2);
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
    tpm: MockTpm,
    trust: TrustBlock,
    ro_security_version: u64,
    policy: RoPolicy,
}

impl Board {
    /// A board fresh from the factory, both slots marked (`used == 0`: first
    /// journal record, TPM floor undefined), or one whose journal already
    /// holds `used` records in its first sector (TPM floor at 1).
    fn factory(key: &SigningKey, v1: &[u8], v1_digest: &[u8; 32], used: usize) -> Self {
        let mut data = vec![ERASED_BYTE; FLASH_SIZE];
        for slot in [Slot::A, Slot::B] {
            let extent = LAYOUT.extent(slot).unwrap();
            let slot = &mut data[extent.offset as usize..][..extent.size as usize];
            slot.copy_from_slice(v1);
            mark::mark_new_flash(slot);
        }
        let mut record = SlotStateRecord::initial(Slot::A, Slot::B, 1, 1, v1_digest);
        for cell in 0..used.max(1) {
            let encoded = record.encode();
            data[cell * encoded.len()..(cell + 1) * encoded.len()].copy_from_slice(&encoded);
            record.seq += 1;
        }
        let tpm = if used > 0 {
            MockTpm::with_floor(1)
        } else {
            MockTpm::default()
        };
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
            tpm,
            trust,
            ro_security_version: 1,
            policy: RoPolicy {
                flash_capacity: FLASH_SIZE as u32,
                provisioned: true,
                tpm: TpmFloorPolicy::IfPresent,
                rollback_nv_index: NV_INDEX,
                stage: StageContract {
                    load_addr: WINDOW.start,
                    capacity: WINDOW.size,
                    start: StageStart::Loaded {
                        compression: fstart_core::Compression::None,
                        workspace: WINDOW.size,
                    },
                },
                ro_below_floor: RoBelowFloorPolicy::default(),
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
        let boot = run(
            "power-cut ro",
            self.layout,
            &self.trust,
            self.ro_security_version,
            &self.policy,
            &mut self.flash,
            &media,
            tpm_attached.then_some(&mut self.tpm),
            &mut load,
        );
        assert!(self.tpm.released || self.tpm.commands == 0, "{boot:?}");
        boot
    }

    /// The security version of the image in `slot`, if RO accepts it.
    fn version_in(&self, slot: Slot) -> Option<u64> {
        let media = Media(self.flash.data.clone());
        let extent = self.layout.extent(slot)?;
        let policy = trust_policy(&self.trust, 0);
        let stage = &self.policy.stage;
        let (root, ..) = verify_slot_bootable(&media, extent, &policy, 0, None, stage)?;
        Some(root.root().security_version)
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

        let boot = match board.ro() {
            Ok(boot) => expect_rw(boot),
            Err(halt) => panic!(
                "RO halted ({}) after cut {cut:?}, used {used}",
                halt.reason()
            ),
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
        for slot in [Slot::A, Slot::B] {
            let version = board.version_in(slot);
            assert!(
                version.is_none_or(|version| version >= board.tpm.floor),
                "floor {} refuses slot {slot:?} (cut {cut:?})",
                board.tpm.floor
            );
        }
        assert!(board.tpm.is_sealed());
        if board.flash.dead {
            continue;
        }

        let mut ctx = boot.handoff(LAYOUT).trial_confirm().unwrap();
        // The broken image crashes before RW confirms its trial.
        if ctx.trial_active && boot.root_digest == broken.2 {
            continue;
        }
        let done = confirm_trial(&mut board.flash, &mut ctx);
        if done.and_then(|_| ctx.mark(&mut board.flash)).is_err() {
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

    // RO sees the last mark, and raises the floor.
    for _ in 0..2 {
        cut_hit |= board.flash.dead;
        board.reboot();
        let boot = expect_rw(board.ro().expect("final boot"));
        assert_eq!(boot.root_digest, fixtures.goals[fixtures.goals.len() - 1].2);
        if board.flash.dead {
            continue;
        }
        let mut ctx = boot.handoff(LAYOUT).trial_confirm().unwrap();
        let done = confirm_trial(&mut board.flash, &mut ctx);
        if done.and_then(|_| ctx.mark(&mut board.flash)).is_err() {
            assert!(board.flash.dead);
        }
    }
    let last = &fixtures.goals[fixtures.goals.len() - 1];
    let record = board.record().unwrap();
    assert_eq!(record.phase, Phase::Stable, "cut {cut:?}");
    assert_eq!(record.root_digest, last.2);
    // The other slot has the release before.
    assert_eq!(board.tpm.floor, GOALS[0].sec, "cut {cut:?}");
    assert!(broken_retired);
    Outcome {
        ops: board.flash.ops,
        boots,
        cut_hit: cut_hit || board.flash.dead,
    }
}

#[test]
fn lifecycle_without_faults_installs_falls_back_and_advances_the_floor() {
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
    // Every starting fill of the first journal sector, so the reservations
    // meet the sector end at every distance.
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

/// A board without a journal, whose TPM accepts version 1 and up. Slot A and B
/// have these security versions, and marks.
fn board_with(key: &SigningKey, versions: [u64; 2]) -> Board {
    let (v1, v1_digest) = slot_image(key, V1);
    let mut board = Board::factory(key, &v1, &v1_digest, 1);
    board.flash.data[..2 * SECTOR_SIZE].fill(ERASED_BYTE);
    board.policy.provisioned = false;
    board.put(key, versions);
    board
}

impl Board {
    fn put(&mut self, key: &SigningKey, versions: [u64; 2]) {
        for (slot, sec) in [Slot::A, Slot::B].into_iter().zip(versions) {
            let image = Image { sec, ..V1 };
            self.slot(slot).copy_from_slice(&slot_image(key, image).0);
            mark::mark_new_flash(self.slot(slot));
        }
    }

    fn slot(&mut self, slot: Slot) -> &mut [u8] {
        let extent = LAYOUT.extent(slot).unwrap();
        &mut self.flash.data[extent.offset as usize..][..extent.size as usize]
    }

    /// Boot into a slot; RO writes no flash for the floor.
    fn boots_rw(&mut self) -> RwBoot<()> {
        self.reboot();
        let boot = expect_rw(self.ro().expect("boot"));
        assert_eq!(self.flash.ops, 0);
        assert!(self.tpm.is_sealed());
        boot
    }
}

#[test]
fn the_floor_rises_to_the_older_of_two_confirmed_slots() {
    const ROOT: usize = 64;
    const STAGE: usize = SECTOR_SIZE;
    const MARK: usize = mark::MARKS_OFFSET;
    let key = ro_key();
    let ab = LAYOUT;
    let a = RO_A_LAYOUT;
    // Versions in A and B, the byte of a slot that is damaged, the new floor.
    for (layout, versions, damage, floor) in [
        (ab, [2, 2], None, 2),
        (ab, [3, 2], None, 2),
        (ab, [2, 3], None, 2),
        (ab, [1, 3], None, 1),
        (ab, [2, 2], Some((Slot::A, MARK)), 1),
        (ab, [2, 2], Some((Slot::B, MARK)), 1),
        (ab, [2, 2], Some((Slot::A, ROOT)), 1),
        (ab, [2, 2], Some((Slot::B, ROOT)), 1),
        (ab, [2, 2], Some((Slot::A, STAGE)), 1),
        (ab, [2, 2], Some((Slot::B, STAGE)), 1),
        // B is no slot there.
        (a, [2, 1], None, 2),
        (a, [2, 2], Some((Slot::A, MARK)), 1),
    ] {
        let mut board = board_with(&key, versions);
        board.layout = layout;
        if let Some((slot, at)) = damage {
            board.slot(slot)[at] ^= 1;
        }
        for _ in 0..2 {
            let boot = board.boots_rw();
            let case = (versions, damage);
            assert_eq!(
                (board.tpm.floor, boot.effective_floor),
                (floor, floor),
                "{case:?}"
            );
        }
        assert!(board.tpm.writes.len() <= 1, "written only to raise it");
    }
}

#[test]
fn an_older_release_is_refused_once_the_floor_rose() {
    let key = ro_key();
    let mut board = board_with(&key, [2, 2]);
    board.boots_rw();
    // Signed and marked all the same.
    board.put(&key, [1, 1]);
    board.reboot();
    let ro = expect_ro(board.ro().unwrap());
    assert_eq!(ro.reason, RecoveryReason::NoValidRwSlot);
    assert_eq!(ro.effective_floor, 2);
    // One good slot is enough.
    board.put(&key, [1, 2]);
    assert_eq!(board.boots_rw().slot, RwSlot::B);

    // What an optional TPM can't do: RO does not know that it had one.
    board.put(&key, [1, 1]);
    board.reboot();
    assert_eq!(
        expect_rw(board.ro_with_tpm(false).unwrap()).effective_floor,
        1
    );
    board.policy.tpm = TpmFloorPolicy::Required;
    assert_eq!(
        board.ro_with_tpm(false).unwrap_err(),
        Halt::TpmPolicy("required TPM 2.0 absent")
    );
}

#[test]
fn a_fault_at_any_tpm_command_leaves_the_old_or_the_new_floor() {
    let key = ro_key();
    // A new TPM, one that lost power before the first write, and a raise.
    let undefined = MockTpm::default;
    let unwritten = || MockTpm {
        written: false,
        ..MockTpm::with_floor(0)
    };
    let raise = || MockTpm::with_floor(1);
    for (old, tpm) in [
        (0, &undefined as &dyn Fn() -> MockTpm),
        (0, &unwritten),
        (1, &raise),
    ] {
        let run = |fault| {
            let mut board = board_with(&key, [3, 2]);
            board.tpm = tpm();
            board.tpm.fault = fault;
            let first = board.ro().map(expect_rw);
            let floor = board.tpm.floor;
            assert!([old, 1, 2].contains(&floor), "{fault:?}: {floor}");
            // Nothing runs with a floor it could change.
            if first.is_ok() {
                assert!(board.tpm.is_sealed(), "{fault:?}");
            }
            let commands = board.tpm.commands;
            assert_eq!(board.boots_rw().effective_floor, 2, "{fault:?}");
            commands
        };
        let commands = run(None);
        assert!(commands > 5);
        for at in 0..commands {
            for fault in [
                TpmFault::CutBefore,
                TpmFault::CutAfter,
                TpmFault::AnswerLost,
            ] {
                run(Some((at, fault)));
            }
        }
    }
}

#[test]
fn a_floor_that_cannot_be_read_defined_or_locked_stops_the_boot() {
    let key = ro_key();
    for policy in [TpmFloorPolicy::IfPresent, TpmFloorPolicy::Required] {
        // Startup, self test, read public, read, lock, hierarchy control.
        for failing in [0x144, 0x143, 0x169, 0x14E, 0x138, 0x121] {
            let mut board = board_with(&key, [2, 2]);
            board.policy.tpm = policy;
            board.tpm.failing = Some(failing);
            assert!(board.ro().is_err(), "{failing:#x}");
        }
        // A new TPM without room for the index.
        let mut board = board_with(&key, [2, 2]);
        board.policy.tpm = policy;
        board.tpm = MockTpm {
            failing: Some(0x12A),
            ..MockTpm::default()
        };
        assert!(board.ro().is_err());
        // The OS may write the index.
        let mut board = board_with(&key, [2, 2]);
        board.policy.tpm = policy;
        board.tpm.attributes |= 1 << 2;
        assert_eq!(
            board.ro().unwrap_err(),
            Halt::TpmPolicy("TPM rollback floor unusable")
        );
        assert!(board.tpm.writes.is_empty());
    }
    // A failed raise keeps the old floor: neither slot is refused.
    let mut board = board_with(&key, [2, 2]);
    board.tpm.failing = Some(0x137);
    assert_eq!(board.boots_rw().effective_floor, 1);

    // A TPM 1.2 counts as none.
    let mut board = board_with(&key, [2, 2]);
    board.tpm.tpm12 = true;
    assert_eq!(expect_rw(board.ro().unwrap()).effective_floor, 1);
    board.policy.tpm = TpmFloorPolicy::Required;
    assert!(board.ro().is_err());
}

/// The OS can bring the TPM there.
#[test]
fn a_tpm_in_lockout_still_starts_ro() {
    let key = ro_key();
    let mut board = board_with(&key, [2, 2]);
    board.tpm = MockTpm::default();
    board.boots_rw();
    board.tpm.lockout = true;
    assert_eq!(board.boots_rw().effective_floor, 2);
    for slot in [Slot::A, Slot::B] {
        board.slot(slot)[0] ^= 1;
    }
    board.reboot();
    assert_eq!(expect_ro(board.ro().unwrap()).effective_floor, 2);
    // The attributes make the difference.
    board.tpm.attributes &= !nv_attr::NO_DA;
    board.reboot();
    assert!(board.ro().is_err());
}

#[test]
fn a_mark_of_the_image_before_does_not_count() {
    let key = ro_key();
    let mut board = board_with(&key, [2, 1]);
    let newer = slot_image(&key, GOALS[0]).0;
    // The marks' place is not erased with the root.
    board.slot(Slot::B)[..mark::MARKS_OFFSET].copy_from_slice(&newer[..mark::MARKS_OFFSET]);
    board.slot(Slot::B)[SECTOR_SIZE..].copy_from_slice(&newer[SECTOR_SIZE..]);
    assert_eq!(board.version_in(Slot::B), Some(2));
    assert_eq!(board.boots_rw().effective_floor, 1);
}

#[test]
fn an_invalid_layout_seals_the_tpm_and_raises_nothing() {
    let key = ro_key();
    let mut board = board_with(&key, [2, 2]);
    board.policy.flash_capacity = SLOT_SIZE;
    let ro = expect_ro(board.ro().unwrap());
    assert_eq!(ro.reason, RecoveryReason::InvalidLayout);
    assert_eq!(ro.effective_floor, 1);
    assert!(board.tpm.is_sealed() && board.tpm.writes.is_empty());
}

/// RO/A: a repair whose trial fails, and one that works and raises the floor.
#[test]
fn ro_a_goes_from_a_failed_trial_to_a_raised_floor() {
    let key = ro_key();
    let (image, digest) = slot_image(&key, GOALS[0]);
    let mut board = board_with(&key, [1, 1]);
    board.layout = RO_A_LAYOUT;
    board.slot(Slot::A)[0] ^= 1;
    for works in [false, true] {
        board.reboot();
        let ctx = expect_ro(board.ro().unwrap())
            .handoff(RO_A_LAYOUT)
            .trial_confirm()
            .unwrap();
        assert!(board.install(&ctx, &image, &digest, GOALS[0]).unwrap());
        for _ in 0..DEFAULT_TRIAL_ATTEMPTS {
            board.reboot();
            let boot = expect_rw(board.ro().unwrap());
            assert!(boot.trial_active);
            assert_eq!(boot.effective_floor, 1);
            if works {
                let mut ctx = boot.handoff(RO_A_LAYOUT).trial_confirm().unwrap();
                confirm_trial(&mut board.flash, &mut ctx).unwrap();
                ctx.mark(&mut board.flash).unwrap();
                break;
            }
        }
    }
    board.reboot();
    assert_eq!(expect_rw(board.ro().unwrap()).effective_floor, 2);
}

/// The TPM is still sealed from the boot before.
#[test]
fn a_reset_of_the_cpu_alone_keeps_the_floor() {
    let key = ro_key();
    let mut board = board_with(&key, [2, 2]);
    board.boots_rw();
    board.put(&key, [3, 3]);
    assert_eq!(expect_rw(board.ro().unwrap()).effective_floor, 2);
    assert!(board.tpm.is_sealed());
    // It rises at the next reset of the TPM.
    assert_eq!(board.boots_rw().effective_floor, 3);
}

#[test]
fn a_disabled_floor_leaves_the_tpm_alone() {
    let key = ro_key();
    let mut board = board_with(&key, [2, 2]);
    board.policy.tpm = TpmFloorPolicy::Disabled;
    assert_eq!(expect_rw(board.ro().unwrap()).effective_floor, 1);
    assert_eq!(board.tpm.commands, 0);
}

/// Without a slot to boot, RO must still start.
#[test]
fn recovery_starts_after_the_floor_rose() {
    let key = ro_key();
    for (policy, floor) in [(RoBelowFloorPolicy::Boot, 3), (RoBelowFloorPolicy::Halt, 2)] {
        let mut board = board_with(&key, [3, 3]);
        board.ro_security_version = 2;
        board.policy.ro_below_floor = policy;
        assert_eq!(board.boots_rw().effective_floor, floor);
        for slot in [Slot::A, Slot::B] {
            board.slot(slot)[0] ^= 1;
        }
        board.reboot();
        let ro = expect_ro(board.ro().expect("recovery"));
        assert_eq!(ro.effective_floor, floor);
    }
}

#[test]
fn both_slots_corrupt_boots_ro() {
    let key = ro_key();
    let (v1, v1_digest) = slot_image(&key, V1);

    // 1. Both Roots corrupt: RO boots itself with NoValidRwSlot, leaves the
    //    TPM floor, and hands off Slot::Recovery.
    let mut board = Board::factory(&key, &v1, &v1_digest, 1);
    for slot in [Slot::A, Slot::B] {
        let ext = LAYOUT.extent(slot).unwrap();
        board.flash.data[ext.offset as usize] ^= 0xff;
    }
    let ro = expect_ro(board.ro().expect("RO boots when both slots are corrupt"));
    assert_eq!(ro.reason, RecoveryReason::NoValidRwSlot);
    assert_eq!(ro.effective_floor, 1);
    assert!(board.tpm.writes.is_empty() && board.tpm.is_sealed());
    let handoff = ro.handoff(LAYOUT);
    assert_eq!(handoff.slot(), Some(Slot::Recovery));
    assert!(handoff.is_recovery());
    let mut ctx = handoff.trial_confirm().unwrap();
    assert!(!ctx.trial_active);
    assert!(!confirm_trial(&mut board.flash, &mut ctx).unwrap());

    // 2. The same with a new TPM: it gets RO's minimum, and is sealed too.
    let mut factory_board = Board::factory(&key, &v1, &v1_digest, 0);
    for slot in [Slot::A, Slot::B] {
        let ext = LAYOUT.extent(slot).unwrap();
        factory_board.flash.data[ext.offset as usize] ^= 0xff;
    }
    let ro = expect_ro(factory_board.ro().expect("RO boots on a factory board"));
    assert_eq!(ro.reason, RecoveryReason::NoValidRwSlot);
    assert_eq!(factory_board.tpm.writes, [1]);
    assert!(factory_board.tpm.is_sealed());

    // 3. Both slots have valid Roots, but their mainstage bytes are corrupt
    //    (load verification fails for active and fallback): falls back to RO.
    let mut load_fail = Board::factory(&key, &v1, &v1_digest, 1);
    for slot in [Slot::A, Slot::B] {
        let ext = LAYOUT.extent(slot).unwrap();
        load_fail.flash.data[ext.offset as usize + SECTOR_SIZE] ^= 0xff;
    }
    let ro = expect_ro(
        load_fail
            .ro()
            .expect("RO boots when both slots fail stage load"),
    );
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
    board.flash.data[ext.offset as usize + SECTOR_SIZE] ^= 0xff;
    let ro = expect_ro(
        board
            .ro()
            .expect("RO/A boots RO when Slot A stage fails load"),
    );
    assert_eq!(ro.reason, RecoveryReason::NoValidRwSlot);
    let handoff = ro.handoff(RO_A_LAYOUT);
    assert_eq!(handoff.slot(), Some(Slot::Recovery));
    assert!(handoff.is_recovery());

    // Corrupt Slot A's Root as well: RO still boots with NoValidRwSlot.
    board.reboot();
    board.flash.data[ext.offset as usize] ^= 0xff;
    let ro = expect_ro(
        board
            .ro()
            .expect("RO/A boots RO when Slot A Root is corrupt"),
    );
    assert_eq!(ro.reason, RecoveryReason::NoValidRwSlot);
    assert_eq!(ro.handoff(RO_A_LAYOUT).slot(), Some(Slot::Recovery));
}

#[test]
fn ro_below_floor_boots_by_default_and_halts_under_halt_policy() {
    let key = ro_key();
    let (v1, v1_digest) = slot_image(&key, V1);
    let mut board = Board::factory(&key, &v1, &v1_digest, 1);
    board.tpm.floor = 3;
    board.ro_security_version = 1;
    for slot in [Slot::A, Slot::B] {
        let ext = LAYOUT.extent(slot).unwrap();
        board.flash.data[ext.offset as usize] ^= 0xff;
    }

    // Default policy (`RoBelowFloorPolicy::Boot`): boots RO even when below floor.
    assert_eq!(board.policy.ro_below_floor, RoBelowFloorPolicy::Boot);
    let ro = expect_ro(
        board
            .ro()
            .expect("RO below floor boots under default policy"),
    );
    assert_eq!(ro.reason, RecoveryReason::NoValidRwSlot);
    assert_eq!(ro.effective_floor, 3);
    assert_eq!(ro.ro_security_version, 1);
    assert_eq!(ro.handoff(LAYOUT).slot(), Some(Slot::Recovery));

    // Explicit `RoBelowFloorPolicy::Halt`: refuses to boot RO below floor.
    board.reboot();
    board.policy.ro_below_floor = RoBelowFloorPolicy::Halt;
    assert_eq!(board.ro().unwrap_err(), Halt::RoBelowFloor);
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
    let ro = expect_ro(
        board
            .ro()
            .expect("RO boots when trial debit write fails without RW fallback"),
    );
    assert_eq!(ro.reason, RecoveryReason::JournalWriteError);
    assert!(board.tpm.is_sealed());
    assert!(board.flash.dead);
    let handoff = ro.handoff(RO_A_LAYOUT);
    assert_eq!(handoff.slot(), Some(Slot::Recovery));
    assert_eq!(handoff.trial_active, 0);
}

#[test]
fn unreadable_journal_with_tpm_locks_floor_and_boots_ro() {
    let key = ro_key();
    let (v1, v1_digest) = slot_image(&key, V1);
    let mut board = Board::factory(&key, &v1, &v1_digest, 1);
    board.tpm.floor = 2;
    board.ro_security_version = 2;
    board.flash.dead = true;

    let ro = expect_ro(board.ro().expect("RO boots when SLOT_STATE cannot be read"));
    assert_eq!(ro.reason, RecoveryReason::JournalReadError);
    assert_eq!(ro.record, None);
    assert_eq!(ro.effective_floor, 2);
    assert!(board.tpm.started);
    assert!(board.tpm.is_sealed());
    assert!(board.tpm.writes.is_empty());
    assert_eq!(ro.handoff(LAYOUT).slot(), Some(Slot::Recovery));

    // The floor read from the TPM is also enforced against RO itself.
    board.reboot();
    board.flash.dead = true;
    board.ro_security_version = 1;
    board.policy.ro_below_floor = RoBelowFloorPolicy::Halt;
    assert_eq!(board.ro().unwrap_err(), Halt::RoBelowFloor);
}

#[test]
fn failed_fallback_persist_boots_ro_without_booting_fallback() {
    let key = ro_key();
    let (v1, v1_digest) = slot_image(&key, V1);
    let mut board = Board::factory(&key, &v1, &v1_digest, 1);
    let enrolled = SlotStateRecord::initial(Slot::A, Slot::B, 1, 1, &v1_digest);
    board.flash.data[0..SECTOR_SIZE].fill(ERASED_BYTE);
    program_record_verified(&mut board.flash, 0, &enrolled).unwrap();

    // Corrupt Slot A's mainstage payload so its Root verifies, its stage load
    // fails, and RO loads Slot B as the journal fallback.
    let ext_a = LAYOUT.extent(Slot::A).unwrap();
    board.flash.data[ext_a.offset as usize + SECTOR_SIZE] ^= 0xff;

    // Fail the very first flash program (persisting the fallback switch to Slot B).
    board.flash.ops = 0;
    board.flash.cut = Some((0, Cut::Torn));
    let ro = expect_ro(
        board
            .ro()
            .expect("RO boots when persisting the load-fallback record fails"),
    );
    assert_eq!(ro.reason, RecoveryReason::JournalWriteError);
    assert!(board.tpm.is_sealed());
    assert!(board.flash.dead);
    assert_eq!(ro.handoff(LAYOUT).slot(), Some(Slot::Recovery));
}

#[test]
fn blank_journal_stage_corruption_falls_back_to_slot_b_and_then_ro() {
    let key = ro_key();
    let (v1, v1_digest) = slot_image(&key, V1);
    let mut board = Board::factory(&key, &v1, &v1_digest, 1);
    // Erase the journal (factory bring-up, TPM disabled) and keep both slots.
    board.flash.data[0..2 * SECTOR_SIZE].fill(ERASED_BYTE);
    board.policy.provisioned = false;
    board.policy.tpm = TpmFloorPolicy::Disabled;

    // Corrupt Slot A's stage bytes while leaving its Root intact.
    let ext_a = LAYOUT.extent(Slot::A).unwrap();
    board.flash.data[ext_a.offset as usize + SECTOR_SIZE] ^= 0xff;
    let boot = expect_rw(
        board
            .ro()
            .expect("RO falls back to Slot B on blank journal"),
    );
    assert_eq!(boot.slot, RwSlot::B);
    assert_eq!(boot.record, None);

    // Corrupt Slot B's stage bytes too: RO falls back to itself.
    let ext_b = LAYOUT.extent(Slot::B).unwrap();
    board.flash.data[ext_b.offset as usize + SECTOR_SIZE] ^= 0xff;
    let ro = expect_ro(
        board
            .ro()
            .expect("RO recovers when both stages are corrupt"),
    );
    assert_eq!(ro.reason, RecoveryReason::NoValidRwSlot);

    // RO/A with Slot A's stage corrupted also falls back to RO.
    board.layout = RO_A_LAYOUT;
    let ro = expect_ro(
        board
            .ro()
            .expect("RO/A recovers when Slot A stage is corrupt"),
    );
    assert_eq!(ro.reason, RecoveryReason::NoValidRwSlot);
}

/// RO/A without a TPM: A is damaged, so RO repairs it, and a repair whose
/// trial is damaged in turn can be repaired again. Power fails at every
/// flash operation of the first repair.
#[test]
fn ro_a_repair_survives_each_flash_cut_and_a_damaged_trial() {
    let key = ro_key();
    let (candidate, digest) = slot_image(&key, GOALS[0]);
    let recover = |board: &mut Board| {
        let ro = expect_ro(board.ro_with_tpm(false).unwrap());
        assert_eq!(ro.reason, RecoveryReason::NoValidRwSlot);
        ro.handoff(RO_A_LAYOUT).trial_confirm().unwrap()
    };
    let run = |cut| {
        let mut board = Board::factory(&key, &candidate, &digest, 0);
        board.layout = RO_A_LAYOUT;
        board.policy.provisioned = false;
        board.policy.tpm = TpmFloorPolicy::Disabled;
        board.flash.data.fill(ERASED_BYTE);
        let ctx = recover(&mut board);
        board.flash.cut = cut;
        let installed = board.install(&ctx, &candidate, &digest, GOALS[0]);
        let ops = board.flash.ops;
        assert_eq!(installed.is_ok(), cut.is_none());
        board.reboot();
        if matches!(board.ro_with_tpm(false).unwrap(), RoBoot::Ro(_)) {
            board.reboot();
            let ctx = recover(&mut board);
            assert!(board.install(&ctx, &candidate, &digest, GOALS[0]).unwrap());
        }
        let a = RO_A_LAYOUT.extent(Slot::A).unwrap().offset as usize;
        for damage in [a, a + SECTOR_SIZE] {
            board.flash.data[damage] ^= 1;
            board.reboot();
            let ro = expect_ro(board.ro_with_tpm(false).unwrap());
            let ctx = ro.handoff(RO_A_LAYOUT).trial_confirm().unwrap();
            assert!(board.install(&ctx, &candidate, &digest, GOALS[0]).unwrap());
            board.reboot();
            assert!(expect_rw(board.ro_with_tpm(false).unwrap()).trial_active);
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
        board.policy.tpm = TpmFloorPolicy::Disabled;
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
        let ro = expect_ro(board.ro_with_tpm(false).unwrap());
        assert_eq!(ro.reason, RecoveryReason::NoValidRwSlot);
        assert_eq!(board.record().unwrap().phase, Phase::Trial);
        let ctx = ro.handoff(layout).trial_confirm().unwrap();
        assert!(
            board
                .install(&ctx, &candidate, &candidate_digest, GOALS[0])
                .unwrap()
        );
        board.reboot();
        assert!(expect_rw(board.ro_with_tpm(false).unwrap()).trial_active);
    }
}
