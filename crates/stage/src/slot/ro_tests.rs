// SPDX-License-Identifier: MIT OR Apache-2.0
//! RO over real FFS-built slot images: the choice, power cuts, and the TPM.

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
    DEFAULT_TRIAL_ATTEMPTS, ERASED_BYTE, SECTOR_SIZE, Slot, SlotExtent, SlotLayout, UpdateContext,
    erase_sector_verified,
};
use fstart_options::cmos::{Ram, SLOT_TRIES};
use p384::ecdsa::SigningKey;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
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
    slot_a: SlotExtent {
        offset: 0x2000,
        size: SLOT_SIZE,
    },
};
const FLASH_SIZE: usize = 0xa000;
const NOTHING_STARTS: RecoveryReason = RecoveryReason::NoValidRwSlot { replace: RwSlot::A };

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

/// CMOS bank 0. With a budget, power fails after that many writes.
#[derive(Clone)]
struct Bank {
    bytes: RefCell<[u8; 128]>,
    budget: Cell<Option<usize>>,
    writes: Cell<usize>,
    /// It keeps what it has.
    stuck: bool,
}

impl Bank {
    /// After a boot that needed no try.
    fn counting() -> Self {
        let bank = Self::lost();
        tries::restore(&bank);
        bank
    }

    fn lost() -> Self {
        Self {
            bytes: RefCell::new([0; 128]),
            budget: Cell::new(None),
            writes: Cell::new(0),
            stuck: false,
        }
    }

    fn with(record: [u8; 8]) -> Self {
        let bank = Self::lost();
        bank.bytes.borrow_mut()[SLOT_TRIES.into()..].copy_from_slice(&record);
        bank
    }

    /// Power failed on the way.
    fn cut(&self) -> bool {
        self.budget.get() == Some(0)
    }

    /// The record of the tries. RO sees no difference between bad ones.
    fn count(&self) -> [u8; 8] {
        let record = |bank: &Self| bank.bytes.borrow()[SLOT_TRIES.into()..].try_into().unwrap();
        let after = self.clone();
        after.budget.set(None);
        tries::restore(&after);
        if record(self) == record(&after) {
            record(self)
        } else {
            [0; 8]
        }
    }
}

impl Ram for Bank {
    fn read(&self, index: u8) -> u8 {
        self.bytes.borrow()[usize::from(index)]
    }
    fn write(&self, index: u8, value: u8) {
        assert!(index >= SLOT_TRIES, "an option was overwritten");
        if self.cut() || self.stuck {
            return;
        }
        self.budget.set(self.budget.get().map(|left| left - 1));
        self.writes.set(self.writes.get() + 1);
        self.bytes.borrow_mut()[usize::from(index)] = value;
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

    fn map(&self, offset: usize, len: usize) -> Option<&[u8]> {
        let end = offset.checked_add(len)?;
        self.0.get(offset..end)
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
    cmos: Bank,
    /// The slots whose stage reads back wrong.
    load_fails: [bool; 2],
    tpm: MockTpm,
    trust: TrustBlock,
    ro_security_version: u64,
    policy: RoPolicy,
}

impl Board {
    /// A board fresh from the factory: both slots marked, CMOS empty, and a new
    /// TPM.
    fn factory(key: &SigningKey, v1: &[u8]) -> Self {
        let mut data = vec![ERASED_BYTE; FLASH_SIZE];
        for slot in [Slot::A, Slot::B] {
            let extent = LAYOUT.extent(slot).unwrap();
            let slot = &mut data[extent.offset as usize..][..extent.size as usize];
            slot.copy_from_slice(v1);
            mark::mark_new_flash(slot);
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
            cmos: Bank::lost(),
            load_fails: [false; 2],
            tpm: MockTpm::default(),
            trust,
            ro_security_version: 1,
            policy: RoPolicy {
                start: super::Start::Reset,
                flash_capacity: FLASH_SIZE as u32,
                tpm: TpmFloorPolicy::IfPresent,
                rollback_nv_index: NV_INDEX,
                stage: SlotContract::Single(StageContract {
                    role: BootstrapRole::Mainstage,
                    load_addr: WINDOW.start,
                    capacity: fstart_ffs::root::Root::parse(&v1[..ROOT_SIZE])
                        .unwrap()
                        .descriptors[0]
                        .unwrap()
                        .loaded_size,
                    start: StageStart::Loaded {
                        compression: fstart_core::Compression::None,
                        workspace: WINDOW.size,
                    },
                }),
                ro_below_floor: RoBelowFloorPolicy::default(),
            },
        }
    }

    fn reboot(&mut self) {
        self.flash.dead = false;
        if self.cmos.cut() {
            self.cmos.budget.set(None);
        }
        self.tpm.reboot();
    }

    fn ro(&mut self) -> Result<RoBoot<()>, Halt> {
        self.ro_with_assets::<NoExtraAssets>(true)
    }

    fn ro_with_tpm(&mut self, tpm_attached: bool) -> Result<RoBoot<()>, Halt> {
        self.ro_with_assets::<NoExtraAssets>(tpm_attached)
    }

    fn ro_with_assets<A: SlotAssetCheck>(
        &mut self,
        tpm_attached: bool,
    ) -> Result<RoBoot<()>, Halt> {
        let mut media = Media(self.flash.data.clone());
        for (slot, fails) in [Slot::A, Slot::B].into_iter().zip(self.load_fails) {
            media.0[LAYOUT.extent(slot).unwrap().offset as usize + SECTOR_SIZE] ^= u8::from(fails);
        }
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
        let boot = run_with_assets::<A, _, _, _>(
            "power-cut ro",
            self.layout,
            &self.trust,
            self.ro_security_version,
            &self.policy,
            &self.cmos,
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
        let found = read_slot(&media, extent, &self.trust, &self.policy.stage)?;
        let (at, size) = (extent.offset as usize, extent.size as usize);
        verify_stage_digest(&SliceBootMedia::new(&media, at, size)?, &found.stage).ok()?;
        Some(found.version())
    }

    /// Install `image` the way the capsule backend does.
    fn install(
        &mut self,
        ctx: &UpdateContext,
        image: &[u8],
        digest: &[u8; 32],
    ) -> Result<(), ServiceError> {
        assert!(!ctx.trial_active);
        let extent = self.layout.extent(ctx.target).unwrap();
        erase_sector_verified(&mut self.flash, extent.offset)?;
        let first = SECTOR_SIZE as u32;
        self.flash
            .erase(extent.offset + first, extent.size - first)?;
        let (root, body) = image.split_at(ROOT_SIZE);
        self.flash.program(extent.offset + ROOT_SIZE as u32, body)?;
        let slot = RwSlot::from_slot(ctx.target).unwrap();
        let renewed = tries::renew(&self.cmos, slot, digest);
        if self.cmos.cut() {
            self.flash.dead = true;
            return Err(ServiceError::HardwareError);
        }
        assert!(renewed);
        self.flash.program(extent.offset, root)
    }

    /// Whether `slot` holds `image`, and how many tries it has.
    fn holds(&self, slot: Slot, image: &[u8], digest: &[u8; 32]) -> Option<u8> {
        let extent = self.layout.extent(slot)?;
        let bytes = &self.flash.data[extent.offset as usize..][..mark::MARKS_OFFSET];
        (bytes == &image[..mark::MARKS_OFFSET])
            .then(|| tries::left(&self.cmos, RwSlot::from_slot(slot).unwrap(), digest))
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
    goals: Vec<(Image, Vec<u8>, [u8; 32])>,
}

impl LifecycleFixtures {
    fn build() -> Self {
        let key = ro_key();
        let v1 = slot_image(&key, V1).0;
        let goals = GOALS
            .iter()
            .map(|&g| {
                let (bytes, digest) = slot_image(&key, g);
                (g, bytes, digest)
            })
            .collect();
        Self { key, v1, goals }
    }
}

/// Where power fails, once in a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    Flash(usize, Cut),
    /// After this many writes to CMOS.
    Cmos(usize),
}

/// Install every goal in turn; a broken one until it has used up its tries.
/// Returns the flash operations and CMOS writes.
fn lifecycle(fixtures: &LifecycleFixtures, fault: Option<Fault>) -> (usize, usize) {
    let broken = fixtures.goals.iter().find(|(g, _, _)| g.broken).unwrap();
    let mut board = Board::factory(&fixtures.key, &fixtures.v1);
    match fault {
        Some(Fault::Flash(at, cut)) => board.flash.cut = Some((at, cut)),
        Some(Fault::Cmos(writes)) => board.cmos.budget.set(Some(writes)),
        None => {}
    }
    let mut goal = 0;
    let mut broken_starts = 0;
    let mut cut_hit = false;
    let mut boots = 0;
    // Two boots after the last goal: RO sees its mark, and raises the floor.
    let mut settled = 0;
    while settled < 2 {
        boots += 1;
        assert!(boots < 60, "stuck at goal {goal} ({fault:?})");
        cut_hit |= board.flash.dead || board.cmos.cut();
        board.reboot();
        // One slot is confirmed at any time.
        let boot = expect_rw(board.ro().unwrap());
        for slot in [Slot::A, Slot::B] {
            let version = board.version_in(slot);
            assert!(version.is_none_or(|version| version >= board.tpm.floor));
        }
        assert!(board.tpm.is_sealed());
        if board.cmos.cut() {
            continue;
        }
        if boot.root_digest == broken.2 {
            assert!(boot.trial_active);
            broken_starts += 1;
            assert!(broken_starts <= DEFAULT_TRIAL_ATTEMPTS, "{fault:?}");
            continue;
        }
        broken_starts = 0;
        let ctx = boot
            .handoff(LAYOUT)
            .update_context(boot.slot.as_slot().other_rw().unwrap());
        let ctx = ctx.unwrap();
        if ctx.mark(&mut board.flash).is_err() {
            assert!(board.flash.dead, "{fault:?}");
            continue;
        }
        let Some((meta, image, digest)) = fixtures.goals.get(goal) else {
            settled += 1;
            assert_eq!(boot.root_digest, fixtures.goals[goal - 1].2);
            continue;
        };
        if boot.root_digest == *digest {
            goal += 1;
            continue;
        }
        match board.holds(ctx.target, image, digest) {
            Some(0) if meta.broken => goal += 1,
            Some(1..) => {}
            // The next boot confirms this one, and then it can install.
            _ if boot.trial_active => {}
            _ => {
                let installed = board.install(&ctx, image, digest);
                assert_eq!(installed.is_err(), board.flash.dead, "{fault:?}");
            }
        }
    }
    // The other slot has the release before.
    assert_eq!(board.tpm.floor, GOALS[0].sec, "{fault:?}");
    assert_eq!(cut_hit, fault.is_some());
    (board.flash.ops, board.cmos.writes.get())
}

#[test]
fn updates_and_a_fallback_survive_a_power_cut_at_every_write() {
    let fixtures = LifecycleFixtures::build();
    let (operations, writes) = lifecycle(&fixtures, None);
    assert!(operations > 12 && writes >= 5 * 8, "{operations} {writes}");
    for at in 0..operations {
        for cut in [Cut::Torn, Cut::After] {
            lifecycle(&fixtures, Some(Fault::Flash(at, cut)));
        }
    }
    for writes in 1..=writes {
        lifecycle(&fixtures, Some(Fault::Cmos(writes)));
    }
}

/// What RO finds, and what happens while it runs.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Event {
    marked: [bool; 2],
    cmos: [u8; 8],
    /// The slots whose stage does not load.
    load_fails: [bool; 2],
    /// After how many writes to CMOS the power fails.
    cut: Option<usize>,
}

/// What came of it.
#[derive(Clone)]
struct Start {
    /// The slot, and whether it was a try. `None` is RO.
    slot: Option<(RwSlot, bool)>,
    cmos: [u8; 8],
    /// The tries left before and after.
    left: [[u8; 2]; 2],
    /// The power failed before anything started.
    died: bool,
    /// RO started because it was asked to.
    asked: bool,
}

impl Event {
    /// All that can happen to a board in this state.
    fn all(marked: [bool; 2], cmos: [u8; 8]) -> Vec<Self> {
        let mut damaged = cmos;
        damaged[2] ^= 1;
        let asked = Bank::with(cmos);
        // Not without a valid record, nor while RO runs because of one.
        let asked = tries::request_recovery(&asked).then(|| asked.count());
        let mut events = Vec::new();
        for cmos in [cmos, [0; 8], damaged].into_iter().chain(asked) {
            let mut add = |load_fails, cut| {
                events.push(Self {
                    marked,
                    cmos,
                    load_fails,
                    cut,
                });
            };
            for fails in [[false, false], [false, true], [true, false], [true, true]] {
                add(fails, None);
            }
            for writes in 1..=8 {
                add([false; 2], Some(writes));
            }
        }
        events
    }

    fn run(&self, board: &mut Board, digests: &[[u8; 32]; 2]) -> Start {
        for (slot, marked) in [Slot::A, Slot::B].into_iter().zip(self.marked) {
            board.slot(slot)[mark::MARKS_OFFSET..SECTOR_SIZE].fill(ERASED_BYTE);
            if marked {
                mark::mark_new_flash(board.slot(slot));
            }
        }
        board.load_fails = self.load_fails;
        board.cmos = Bank::with(self.cmos);
        board.cmos.budget.set(self.cut);
        let left = |cmos: &Bank| {
            [RwSlot::A, RwSlot::B].map(|slot| tries::left(cmos, slot, &digests[slot.index()]))
        };
        let before = left(&board.cmos);
        let slot = match board.ro().unwrap() {
            RoBoot::Rw(rw) => Some((rw.slot, rw.trial_active)),
            RoBoot::Ro(_) => None,
        };
        // Once lost tries are back, the slot or RO that brought them back
        // counts as started.
        let restored = board.cmos.writes.get() == 8 && !matches!(slot, Some((_, true)));
        Start {
            slot,
            cmos: board.cmos.count(),
            left: [before, left(&board.cmos)],
            died: board.cmos.cut() && !restored,
            asked: tries::in_recovery(&board.cmos),
        }
    }
}

/// From several boards, every state that crashes, good boots, stages that do
/// not load, and lost, damaged or half-written CMOS lead to.
#[test]
fn no_sequence_of_boots_tries_a_slot_more_than_its_tries() {
    let key = ro_key();
    let images = [1, 2].map(|fw| slot_image(&key, Image { fw, ..V1 }));
    let [v1, v2] = &images;
    for (layout, slots, marked, most_starts) in [
        (LAYOUT, [v1, v2], [true, false], [0, 3]),
        (LAYOUT, [v1, v2], [false, false], [3, 3]),
        (LAYOUT, [v2, v2], [false, true], [3, 0]),
        // The older one starts only if the confirmed one does not load.
        (LAYOUT, [v1, v2], [false, true], [3, 0]),
        (RO_A_LAYOUT, [v1, v1], [false, false], [3, 0]),
    ] {
        let mut board = Board::factory(&key, &v1.0);
        board.layout = layout;
        board.policy.tpm = TpmFloorPolicy::Disabled;
        board.slot(Slot::A).copy_from_slice(&slots[0].0);
        board.slot(Slot::B).copy_from_slice(&slots[1].0);
        let digests = slots.map(|slot| slot.1);
        let mut known = HashMap::new();
        // The marks, CMOS, and how often each slot was tried since a confirmed
        // slot or RO started last.
        let first = (marked, [0; 8], [0; 2]);
        let (mut seen, mut todo) = (HashSet::from([first]), Vec::from([first]));
        let mut most = [0; 2];
        while let Some((marked, cmos, starts)) = todo.pop() {
            for event in Event::all(marked, cmos) {
                let start = (known.entry(event.clone()))
                    .or_insert_with(|| event.run(&mut board, &digests))
                    .clone();
                let mut next = vec![(marked, start.cmos, starts)];
                match start.slot {
                    _ if start.died => {}
                    Some((slot, true)) => {
                        let (index, other) = (slot.index(), 1 - slot.index());
                        let mut starts = starts;
                        starts[index] += 1;
                        assert!(starts[index] <= DEFAULT_TRIAL_ATTEMPTS, "{event:?}");
                        most[index] = most[index].max(starts[index]);
                        let [before, after] = start.left;
                        assert_eq!(after[index] + 1, before[index], "{event:?}");
                        // Also if that one did not load.
                        assert_eq!(after[other], before[other], "{event:?}");
                        // It crashes, or gets its mark.
                        let mut marked = marked;
                        marked[index] = true;
                        next = vec![(event.marked, start.cmos, starts)];
                        next.push((marked, start.cmos, [0; 2]));
                    }
                    Some((slot, false)) => {
                        assert!(marked[slot.index()] && !event.load_fails[slot.index()]);
                        next = vec![(marked, start.cmos, [0; 2])];
                    }
                    None if start.asked => {
                        assert_eq!(start.left[0], start.left[1], "{event:?}");
                        assert!(!tries::take_recovery(&Bank::with(start.cmos), true));
                    }
                    None => {
                        let count = if layout.is_ab() { 2 } else { 1 };
                        assert!((0..count).all(|i| !marked[i] || event.load_fails[i]));
                        next = vec![(marked, start.cmos, [0; 2])];
                    }
                }
                todo.extend(next.into_iter().filter(|next| seen.insert(*next)));
            }
        }
        assert_eq!(most, most_starts, "{} states", seen.len());
    }
}

/// Its handoff is another one. It is not even entered, marked or not.
#[test]
fn a_slot_of_another_family_does_not_start() {
    let key = ro_key();
    let old = |fw| build_slot_image(&key, *b"POWER-CUT-TEST-0", fw, 1, WINDOW.start, 0x4000).0;
    let mut board = board_with(&key, [1, 1]);
    for marked in [false, true] {
        board.slot(Slot::B).copy_from_slice(&old(2));
        if marked {
            mark::mark_new_flash(board.slot(Slot::B));
        }
        let boot = board.boots_rw();
        assert_eq!((boot.slot, boot.trial_active), (RwSlot::A, false));
    }
    board.slot(Slot::A).copy_from_slice(&old(1));
    mark::mark_new_flash(board.slot(Slot::A));
    board.reboot();
    assert_eq!(expect_ro(board.ro().unwrap()).reason, NOTHING_STARTS);
}

#[test]
fn waking_does_not_start_a_pending_update_or_spend_a_try() {
    let key = ro_key();
    let mut board = Board::factory(&key, &slot_image(&key, V1).0);
    board.cmos = Bank::counting();
    let (release, digest) = slot_image(&key, GOALS[0]);
    board.slot(Slot::B).copy_from_slice(&release);
    board.policy.start = super::Start::Resume;
    assert_eq!(expect_rw(board.ro().unwrap()).slot, RwSlot::A);
    assert_eq!(
        tries::left(&board.cmos, RwSlot::B, &digest),
        DEFAULT_TRIAL_ATTEMPTS
    );
    board.reboot();
    board.policy.start = super::Start::Reset;
    assert_eq!(expect_rw(board.ro().unwrap()).slot, RwSlot::B);
}

/// As on a platform without such storage: RO still starts what is marked.
#[test]
fn without_storage_only_a_marked_slot_starts() {
    let key = ro_key();
    let mut board = board_with(&key, [1, 1]);
    let update = slot_image(&key, GOALS[0]).0;
    board.slot(Slot::B).copy_from_slice(&update);
    let run = |board: &Board| {
        run(
            "no storage",
            board.layout,
            &board.trust,
            board.ro_security_version,
            &RoPolicy {
                tpm: TpmFloorPolicy::Disabled,
                ..board.policy
            },
            &tries::Unavailable,
            &Media(board.flash.data.clone()),
            None::<&mut MockTpm>,
            &mut |_, _, _| Ok(()),
        )
        .unwrap()
    };
    let boot = expect_rw(run(&board));
    assert_eq!((boot.slot, boot.trial_active), (RwSlot::A, false));
    assert!(!tries::request_recovery(&tries::Unavailable));
    board.slot(Slot::A)[0] ^= 1;
    expect_ro(run(&board));
}

#[test]
fn cmos_that_does_not_count_tries_nothing() {
    let key = ro_key();
    let (v1, v2) = (slot_image(&key, V1).0, slot_image(&key, GOALS[0]).0);
    let mut board = Board::factory(&key, &v1);
    board.slot(Slot::B).copy_from_slice(&v2);
    board.cmos = Bank {
        stuck: true,
        ..Bank::counting()
    };
    assert_eq!(expect_rw(board.ro().unwrap()).slot, RwSlot::A);
    // Not even the only slot. RO can repair it.
    board.slot(Slot::A)[0] ^= 1;
    board.reboot();
    let ro = expect_ro(board.ro().unwrap());
    let replace = RwSlot::A;
    assert_eq!(ro.reason, RecoveryReason::NoValidRwSlot { replace });
}

/// Only the TPM's minimum refuses a confirmed slot for its security version.
#[test]
fn a_confirmed_slot_with_a_lower_security_version_is_a_fallback() {
    let key = ro_key();
    for (floor, starts) in [(1, true), (2, false)] {
        let mut board = board_with(&key, [1, 2]);
        board.tpm = MockTpm::with_floor(floor);
        // Slot B, on a board that ran A before.
        let extent = LAYOUT.extent(Slot::B).unwrap();
        board.slot(Slot::B)[mark::MARKS_OFFSET..SECTOR_SIZE].fill(ERASED_BYTE);
        let root = fstart_crypto::digest::hash_sha256(&board.slot(Slot::B)[..ROOT_SIZE]);
        let peer = LAYOUT.extent(Slot::A);
        mark::confirm(&mut board.flash, extent, &root, peer).unwrap();
        let boot = expect_rw(board.ro().unwrap());
        assert_eq!((boot.slot, boot.trial_active), (RwSlot::B, false));
        board.load_fails[1] = true;
        board.reboot();
        match board.ro().unwrap() {
            RoBoot::Rw(rw) => {
                assert!(starts);
                assert_eq!((rw.slot, rw.effective_floor), (RwSlot::A, 1));
                assert!(!rw.trial_active);
            }
            RoBoot::Ro(ro) => assert!(!starts, "{ro:?}"),
        }
    }
}

/// A board that has booted before, whose TPM accepts version 1 and up. Slot A
/// and B have these security versions, and marks.
fn board_with(key: &SigningKey, versions: [u64; 2]) -> Board {
    let mut board = Board::factory(key, &slot_image(key, V1).0);
    board.tpm = MockTpm::with_floor(1);
    board.cmos = Bank::counting();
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

    /// Boot into a slot.
    fn boots_rw(&mut self) -> RwBoot<()> {
        self.boots_rw_with_assets::<NoExtraAssets>()
    }

    fn boots_rw_with_assets<A: SlotAssetCheck>(&mut self) -> RwBoot<()> {
        self.reboot();
        let boot = expect_rw(self.ro_with_assets::<A>(true).expect("boot"));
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
    assert_eq!(ro.reason, NOTHING_STARTS);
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
fn a_damaged_directory_cannot_pin_a_confirmed_slot() {
    let key = ro_key();
    let mut board = Board::factory(&key, &slot_image(&key, V1).0);
    for slot in [Slot::A, Slot::B] {
        let bytes = board.slot(slot);
        let root = fstart_ffs::root::Root::parse(&bytes[..ROOT_SIZE]).unwrap();
        bytes[root.directory.offset as usize] ^= 1;
        board.reboot();
        let boot = board.ro().unwrap();
        if slot == Slot::A {
            assert_eq!(expect_rw(boot).slot, RwSlot::B);
        } else {
            expect_ro(boot);
        }
    }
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

/// RO/A: a repair whose three starts fail, and the same image again, which
/// works and raises the floor.
#[test]
fn ro_a_goes_from_a_failed_trial_to_a_raised_floor() {
    let key = ro_key();
    let (image, digest) = slot_image(&key, GOALS[0]);
    let mut board = board_with(&key, [1, 1]);
    board.layout = RO_A_LAYOUT;
    board.slot(Slot::A)[0] ^= 1;
    for works in [false, true] {
        board.reboot();
        let ro = expect_ro(board.ro().unwrap());
        assert_eq!(ro.reason, NOTHING_STARTS);
        let ctx = ro.handoff(RO_A_LAYOUT).update_context(Slot::A).unwrap();
        board.install(&ctx, &image, &digest).unwrap();
        for _ in 0..DEFAULT_TRIAL_ATTEMPTS {
            let boot = board.boots_rw();
            assert!(boot.trial_active);
            assert_eq!(boot.effective_floor, 1);
            if works {
                let ctx = boot.handoff(RO_A_LAYOUT).update_context(Slot::B).unwrap();
                ctx.mark(&mut board.flash).unwrap();
                break;
            }
        }
    }
    assert_eq!(board.boots_rw().effective_floor, 2);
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

impl Board {
    fn asks_for_recovery(&mut self) {
        assert!(tries::request_recovery(&self.cmos));
    }

    /// From the slot that starts after a recovery.
    fn asks_after_reset(&mut self) {
        self.reboot();
        expect_rw(self.ro().unwrap());
        self.asks_for_recovery();
    }

    /// The update that RO authorizes after consuming the request.
    fn boots_ro(&mut self) -> UpdateContext {
        self.reboot();
        let ro = expect_ro(self.ro().unwrap());
        let RecoveryReason::Requested { replace } = ro.reason else {
            panic!("expected requested recovery")
        };
        ro.handoff(self.layout)
            .update_context(replace.as_slot())
            .unwrap()
    }
}

/// The only way to replace slot A of a healthy RO/A board.
#[test]
fn a_requested_recovery_starts_ro_once_and_takes_an_update() {
    let key = ro_key();
    let (image, digest) = slot_image(&key, GOALS[0]);
    // The slots of a new board are alike. It starts A, so B can go.
    for (layout, target) in [(RO_A_LAYOUT, RwSlot::A), (LAYOUT, RwSlot::B)] {
        let mut board = board_with(&key, [1, 1]);
        board.layout = layout;
        board.asks_for_recovery();
        let ctx = board.boots_ro();
        assert_eq!(
            (ctx.running_slot, ctx.target),
            (Slot::Recovery, target.as_slot())
        );
        assert_eq!(ctx.running_fw_version, V1.fw);
        assert!(board.tpm.is_sealed());
        // Nobody installed anything.
        assert!(!board.boots_rw().trial_active);

        board.asks_for_recovery();
        let ctx = board.boots_ro();
        board.install(&ctx, &image, &digest).unwrap();
        for left in (0..DEFAULT_TRIAL_ATTEMPTS).rev() {
            let boot = board.boots_rw();
            assert_eq!((boot.slot, boot.trial_active), (target, true));
            // A request in between costs no try.
            board.asks_for_recovery();
            board.boots_ro();
            assert_eq!(tries::left(&board.cmos, target, &digest), left);
        }
    }
}

#[test]
fn a_requested_recovery_replaces_the_slot_ro_can_spare() {
    let key = ro_key();
    let trial = slot_image(&key, GOALS[0]).0;
    // B was confirmed last.
    let mut board = board_with(&key, [2, 2]);
    board.policy.tpm = TpmFloorPolicy::Disabled;
    board.slot(Slot::B)[mark::MARKS_OFFSET..SECTOR_SIZE].fill(ERASED_BYTE);
    let root = fstart_crypto::digest::hash_sha256(&board.slot(Slot::B)[..ROOT_SIZE]);
    let [a, b] = [Slot::A, Slot::B].map(|slot| LAYOUT.extent(slot).unwrap());
    mark::confirm(&mut board.flash, b, &root, Some(a)).unwrap();
    board.asks_for_recovery();
    let ctx = board.boots_ro();
    // As from the slot: nothing below what is confirmed.
    assert_eq!((ctx.target, ctx.effective_floor), (Slot::A, 2));
    // Then its last stage breaks, so A is the one to keep.
    board.slot(Slot::B)[SECTOR_SIZE] ^= 1;
    board.asks_after_reset();
    assert_eq!(board.boots_ro().target, Slot::B);
    // Or it holds an update that is newer, but never ran.
    board.slot(Slot::B).copy_from_slice(&trial);
    board.asks_after_reset();
    assert_eq!(board.boots_ro().target, Slot::B);
}

/// The OS that sleeps was started by RO, or by a slot. It is the same after it
/// wakes, whatever it asked for or installed.
#[test]
fn a_resume_returns_to_what_was_running() {
    let key = ro_key();
    let (image, digest) = slot_image(&key, GOALS[0]);
    let mut board = board_with(&key, [1, 1]);
    let wakes = |board: &mut Board| {
        board.policy.start = super::Start::Resume;
        board.reboot();
        let before = board.cmos.count();
        let boot = board.ro().unwrap();
        assert_eq!(board.cmos.count(), before);
        board.policy.start = super::Start::Reset;
        boot
    };
    board.boots_rw();
    board.asks_for_recovery();
    assert_eq!(expect_rw(wakes(&mut board)).slot, RwSlot::A);
    let ctx = board.boots_ro();
    expect_ro(wakes(&mut board));
    // Else it could not tell any more what was running.
    assert!(!tries::request_recovery(&board.cmos));
    board.install(&ctx, &image, &digest).unwrap();
    expect_ro(wakes(&mut board));
    assert!(board.boots_rw().trial_active);
}

#[test]
fn a_request_that_cannot_be_taken_back_or_is_against_the_policy_starts_a_slot() {
    let key = ro_key();
    let mut board = board_with(&key, [1, 1]);
    board.asks_for_recovery();
    board.cmos.stuck = true;
    for _ in 0..2 {
        assert_eq!(board.boots_rw().slot, RwSlot::A);
    }
    // RO below the floor may not run, but the board must not stop either.
    let mut board = board_with(&key, [3, 3]);
    board.tpm.floor = 3;
    board.policy.ro_below_floor = RoBelowFloorPolicy::Halt;
    board.asks_for_recovery();
    board.boots_rw();
    // The request is gone.
    board.policy.ro_below_floor = RoBelowFloorPolicy::Boot;
    board.boots_rw();
    board.asks_for_recovery();
    assert_eq!(board.boots_ro().effective_floor, 3);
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

/// A bad root and a bad stage, with and without a slot B. RO replaces the slot
/// that can't start.
#[test]
fn without_a_slot_ro_starts_and_chooses_the_one_to_replace() {
    let key = ro_key();
    for at in [0, SECTOR_SIZE] {
        let mut board = Board::factory(&key, &slot_image(&key, V1).0);
        for slot in [Slot::A, Slot::B] {
            board.slot(slot)[at] ^= 1;
        }
        for layout in [LAYOUT, RO_A_LAYOUT] {
            board.layout = layout;
            board.reboot();
            let ro = expect_ro(board.ro().unwrap());
            assert_eq!(ro.reason, NOTHING_STARTS);
            assert!(board.tpm.is_sealed());
            let handoff = ro.handoff(layout);
            assert!(handoff.is_recovery());
            let ffs = fstart_core::description::Range::new(0, 1);
            let region = super::super::BootRegion::recovery(ffs, handoff, ro.reason);
            let ctx = region.update_context().unwrap();
            assert_eq!((ctx.running_slot, ctx.target), (Slot::Recovery, Slot::A));
            assert!(!ctx.trial_active);
        }
        // A is whole, and has used up its tries.
        board.layout = LAYOUT;
        board.slot(Slot::A)[at] ^= 1;
        board.slot(Slot::A)[mark::MARKS_OFFSET..SECTOR_SIZE].fill(ERASED_BYTE);
        for _ in 0..DEFAULT_TRIAL_ATTEMPTS {
            assert_eq!(board.boots_rw().slot, RwSlot::A);
        }
        board.reboot();
        let replace = RwSlot::B;
        let reason = RecoveryReason::NoValidRwSlot { replace };
        assert_eq!(expect_ro(board.ro().unwrap()).reason, reason);
    }
}

#[test]
fn ro_below_floor_boots_by_default_and_halts_under_halt_policy() {
    let key = ro_key();
    let mut board = board_with(&key, [1, 1]);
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
    assert_eq!(ro.reason, NOTHING_STARTS);
    assert_eq!(ro.effective_floor, 3);
    assert_eq!(ro.ro_security_version, 1);
    assert_eq!(ro.handoff(LAYOUT).slot(), Some(Slot::Recovery));

    // Explicit `RoBelowFloorPolicy::Halt`: refuses to boot RO below floor.
    board.reboot();
    // Then nothing starts, and lost tries stay lost.
    board.policy.ro_below_floor = RoBelowFloorPolicy::Halt;
    board.cmos = Bank::lost();
    assert_eq!(board.ro().unwrap_err(), Halt::RoBelowFloor);
    assert_eq!(board.cmos.writes.get(), 0);
    board.reboot();
    board.policy.ro_below_floor = RoBelowFloorPolicy::Boot;
    expect_ro(board.ro().unwrap());
    assert_eq!(board.cmos.count(), Bank::counting().count());
}

/// A confirmed Intel multi-stage (`Chain`) slot whose slot-local `fsp-m` or
/// `fsp-s` is damaged must be rejected by RO so the machine falls back to its
/// healthy peer instead of entering the slot and halting forever.
#[test]
fn damaged_slot_local_fsp_falls_back_from_confirmed_slot_to_peer() {
    use fstart_core::ffs::{Compression, FileType, SegmentFlags, SegmentKind, Signature};
    use fstart_ffs::builder::{
        BootRootConfig, FfsImageConfig, InputFile, InputRegion, InputSegment, build_image_with_root,
    };
    use p384::ecdsa::signature::Signer;

    let key = ro_key();
    let fsp_m = [0x4du8; 64];
    let fsp_s = [0x53u8; 64];
    let stage = |name: &str, load_addr: u64, fill: u8| InputFile {
        name: name.into(),
        file_type: FileType::StageCode,
        segments: vec![InputSegment {
            name: ".flat".into(),
            kind: SegmentKind::Code,
            data: vec![fill; 64],
            mem_size: None,
            load_addr,
            compression: Compression::None,
            flags: SegmentFlags::CODE,
        }],
    };
    let fsp = |name: &str, bytes: &[u8]| InputFile {
        name: name.into(),
        file_type: FileType::Data,
        segments: vec![InputSegment {
            name: ".fsp".into(),
            kind: SegmentKind::Code,
            data: bytes.to_vec(),
            mem_size: None,
            load_addr: 0,
            compression: Compression::None,
            flags: SegmentFlags::CODE,
        }],
    };
    let config = FfsImageConfig {
        keys: vec![verification_key(0, &key)],
        regions: vec![InputRegion::container(
            "ro",
            vec![
                stage("bootblock", WINDOW.start, 0x11),
                stage("postcar", WINDOW.start + 0x100, 0x22),
                stage("ramstage", WINDOW.start + 0x200, 0x33),
                fsp("fsp-m", &fsp_m),
                fsp("fsp-s", &fsp_s),
            ],
        )],
    };
    let root = BootRootConfig {
        image_family: FAMILY,
        security_version: 1,
        fw_version: 1,
        bootstrap: vec![
            ("bootblock".into(), BootstrapRole::First),
            ("postcar".into(), BootstrapRole::Postcar),
            ("ramstage".into(), BootstrapRole::Mainstage),
        ],
        root_at_start: true,
    };
    let sign = |bytes: &[u8]| -> Result<Signature, std::string::String> {
        let sig: p384::ecdsa::Signature = key.sign(bytes);
        Ok(Signature::ecdsa_p384(0, sig.to_bytes().into()))
    };
    let mut slot_img = build_image_with_root(&config, &root, &sign).unwrap().image;
    let parsed_root = fstart_ffs::root::Root::parse(&slot_img[..ROOT_SIZE]).unwrap();
    let dir_off = parsed_root.directory.offset as usize;
    let dir_len = parsed_root.directory.size as usize;
    let view = fstart_ffs::DirectoryView::parse(&slot_img[dir_off..dir_off + dir_len]).unwrap();
    let (fsp_m_off, _, _) = view.in_place_data_file("fsp-m").unwrap();
    let (fsp_s_off, _, _) = view.in_place_data_file("fsp-s").unwrap();
    slot_img.resize(SLOT_SIZE as usize, ERASED_BYTE);

    let chain_contract = SlotContract::Chain([
        StageContract {
            role: BootstrapRole::First,
            load_addr: WINDOW.start,
            capacity: WINDOW.size,
            start: StageStart::Stored,
        },
        StageContract {
            role: BootstrapRole::Postcar,
            load_addr: WINDOW.start + 0x100,
            capacity: WINDOW.size,
            start: StageStart::Loaded {
                compression: Compression::None,
                workspace: WINDOW.size,
            },
        },
        StageContract {
            role: BootstrapRole::Mainstage,
            load_addr: WINDOW.start + 0x200,
            capacity: WINDOW.size,
            start: StageStart::Loaded {
                compression: Compression::None,
                workspace: WINDOW.size,
            },
        },
    ]);

    struct FspAssets;
    impl SlotAssetCheck for FspAssets {
        fn check<M: BootMedia + ?Sized>(
            media: &SliceBootMedia<'_, M>,
            directory: fstart_ffs::root::DirectoryRef,
        ) -> Result<(), LoadError> {
            verify_in_place_assets(media, directory, &["fsp-m", "fsp-s"])
        }
    }

    for corrupt_off in [fsp_m_off as usize, fsp_s_off as usize] {
        let mut board = Board::factory(&key, &slot_img);
        board.policy.stage = chain_contract;
        // Confirm both slots so Slot A is the preferred confirmed slot.
        assert_eq!(board.boots_rw_with_assets::<FspAssets>().slot, RwSlot::A);
        // Flip one byte inside Slot A's FSP-M or FSP-S without touching Root,
        // stages, or directory.
        board.slot(Slot::A)[corrupt_off] ^= 0xff;
        board.reboot();
        let booted = board.boots_rw_with_assets::<FspAssets>();
        assert_eq!(
            booted.slot,
            RwSlot::B,
            "RO must reject confirmed Slot A with damaged FSP at offset {corrupt_off:#x} and boot Slot B"
        );
    }
}
