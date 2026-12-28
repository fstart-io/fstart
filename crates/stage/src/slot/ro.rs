// SPDX-License-Identifier: MIT OR Apache-2.0
//! The RO stage of RO/A/B firmware updates, shared by every platform.
//!
//! A platform opens the `SLOT_STATE` flash and a memory-mapped view of the
//! slots, probes its TPM, and calls [`run`]. It gets back a [`RoBoot`] saying
//! whether to enter an authenticated RW slot ([`RoBoot::Rw`], with its stage
//! loaded) or continue in RO itself as recovery ([`RoBoot::Ro`]); or a
//! [`Halt`] it must honour. [`resolve`] does that for a stage that is the same
//! image in RO and in a slot. Flash transport, console, caching and hardware
//! locks stay in the platform.
//!
//! Every step fails closed:
//! 1. Validate the slot layout and run one authoritative scan of the journal;
//!    RO's own appends update it ([`JournalScan::note_append`]).
//! 2. With a TPM: `TPM2_Startup` and self test, read the rollback floor (or,
//!    with a journal scan, define it on the factory boot from the lowest
//!    authentic RW slot), advance it for `FloorPending` once every slot holds
//!    the confirmed image, record the enrollment in the journal, and
//!    write-lock the NV index before continuing in either RW or RO.
//! 3. Without a TPM: halt when the board requires one, when the journal has
//!    floor work pending (`FloorPending`, `Syncing`), or when the journal
//!    records an enrolled TPM and policy halts on removal.
//! 4. Select and authenticate the slot ([`select_slot_scanned`]).
//! 5. Load its mainstage into the platform's window. If that fails, try the
//!    journal's fallback slot and persist the fallback
//!    ([`SlotStateRecord::next_load_fallback`]).
//! 6. If the layout is invalid, the journal cannot be read or written, or no
//!    RW slot is bootable, continue in RO ([`RoBoot::Ro`]) unless RO's own
//!    security version is below the rollback floor and board policy selects
//!    [`RoBelowFloorPolicy::Halt`]. Only TPM policy and
//!    [`RoBelowFloorPolicy::Halt`] produce a [`Halt`].

use core::convert::Infallible;

use fstart_core::description::Range;
use fstart_core::ffs::trust::TrustBlock;
use fstart_core::services::{BootMedia, FlashRegion, ServiceError};
use fstart_crypto::digest::Sha256Hasher;
use fstart_driver_tpm::Transport;
use fstart_driver_tpm::tpm20::{self, FloorAdvance, StartupType};
pub use fstart_ffs::root::BootstrapDescriptor;
use fstart_ffs::root::{AuthenticatedRoot, ROOT_SIZE, RootPolicy};
pub use fstart_ffs::root::{BootstrapRole, SlotContract, StageContract, StageStart};
use fstart_ffs::slot_state::{
    JournalScan, Phase, ScanStatus, Slot, SlotExtent, SlotLayout, SlotStateRecord,
    scan_journal_flash,
};

use super::{
    ActiveSlotHandoff, BootRegion, RecoveryReason, RwSlot, SelectorPolicy, SlotDecision, append_ro,
    select_slot_scanned,
};
use crate::boot::{LoadError, MemoryPolicy, MemoryWindow};
use crate::root::{MAX_DIRECTORY_SIZE, SliceBootMedia, read_boot_root_with_digest};

/// How RO handles the TPM 2.0 rollback-floor NV index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TpmFloorPolicy {
    /// Board has no TPM; use the RO minimum floor only.
    Disabled,
    /// Board has an optional plug-in TPM header.
    ///
    /// When a TPM answers, RO uses it for the rollback floor (provisioning
    /// the NV index on first enrollment when `provision` is set). If no TPM
    /// answers while `FloorPending` or `Syncing` is active, RO always halts
    /// so an in-flight floor advance cannot silently drop. On an otherwise
    /// settled record that previously enrolled a TPM, RO halts only when
    /// `halt_on_removal` is true; otherwise it logs a warning and falls back
    /// to the RO minimum floor.
    OptionalHeader {
        provision: bool,
        halt_on_removal: bool,
    },
    /// Board always has a TPM (soldered / onboard / fTPM).
    ///
    /// Halts whenever no TPM 2.0 answers, both before and after enrollment.
    /// Provision the NV index on first enrollment when `provision` is set.
    Required { provision: bool },
}

impl TpmFloorPolicy {
    pub const fn enabled(self) -> bool {
        !matches!(self, Self::Disabled)
    }

    pub const fn required(self) -> bool {
        matches!(self, Self::Required { .. })
    }

    pub const fn halt_on_removal(self) -> bool {
        matches!(
            self,
            Self::Required { .. }
                | Self::OptionalHeader {
                    halt_on_removal: true,
                    ..
                }
        )
    }

    pub const fn provision(self) -> bool {
        matches!(
            self,
            Self::OptionalHeader {
                provision: true,
                ..
            } | Self::Required { provision: true }
        )
    }
}

/// How RO handles falling back to itself when its own security version is below
/// the effective rollback floor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RoBelowFloorPolicy {
    /// Boot RO anyway (default).
    #[default]
    Boot,
    /// Refuse to boot an RO older than the rollback floor and halt.
    Halt,
}

/// Board policy for the RO stage, as plain values.
#[derive(Debug, Clone, Copy)]
pub struct RoPolicy {
    /// A blank journal is lost state, not factory bring-up
    /// ([`SelectorPolicy::provisioned`]).
    pub provisioned: bool,
    /// TPM 2.0 rollback-floor enforcement and enrollment policy.
    pub tpm: TpmFloorPolicy,
    /// TPM 2.0 NV index of the rollback floor.
    pub rollback_nv_index: u32,
    /// The stages this platform runs; a slot with others is refused.
    pub stages: SlotContract,
    /// Whether RO boots or halts when falling back to itself below the floor.
    pub ro_below_floor: RoBelowFloorPolicy,
}

impl RoPolicy {
    /// No rollback floor beyond RO's own, and a blank journal is a new board.
    pub const fn without_tpm(stages: SlotContract) -> Self {
        Self {
            provisioned: false,
            tpm: TpmFloorPolicy::Disabled,
            rollback_nv_index: 0,
            stages,
            ro_below_floor: RoBelowFloorPolicy::Boot,
        }
    }
}

/// RO's decision: either boot an authenticated RW slot (A or B) or continue in
/// RO itself as a recovery boot.
#[derive(Debug, Clone, Copy)]
#[expect(
    clippy::large_enum_variant,
    reason = "no_std: returned once per boot, no heap to Box"
)]
pub enum RoBoot<E> {
    /// Boot the selected, authenticated RW slot with its loaded stage.
    Rw(RwBoot<E>),
    /// Continue booting in RO itself because no RW slot is bootable.
    Ro(RoRecovery),
}

impl<E> RoBoot<E> {
    pub fn handoff(&self, layout: SlotLayout) -> ActiveSlotHandoff {
        match self {
            Self::Rw(rw) => rw.handoff(layout),
            Self::Ro(ro) => ro.handoff(layout),
        }
    }
}

/// Authenticated RW slot selected and loaded by RO.
#[derive(Debug, Clone, Copy)]
pub struct RwBoot<E> {
    pub slot: RwSlot,
    pub extent: SlotExtent,
    pub root: AuthenticatedRoot,
    pub root_digest: [u8; 32],
    pub record: Option<SlotStateRecord>,
    pub trial_active: bool,
    pub sync_pending: bool,
    pub journal_rebuild: Option<Slot>,
    /// A TPM answered and its rollback floor is locked for this boot.
    pub tpm_present: bool,
    pub tpm_floor: u64,
    pub effective_floor: u64,
    /// What the platform's loader returned for the stage.
    pub stage: E,
}

impl<E> RwBoot<E> {
    pub fn handoff(&self, layout: SlotLayout) -> ActiveSlotHandoff {
        ActiveSlotHandoff::from_decision(
            layout,
            self.effective_floor,
            self.slot,
            &self.root,
            self.root_digest,
            self.record,
            self.trial_active,
            self.sync_pending,
            self.journal_rebuild,
        )
        .with_tpm(self.tpm_present, self.tpm_floor)
    }
}

/// Recovery boot in RO itself when no RW slot is bootable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoRecovery {
    /// Why RO fell back to booting itself instead of an RW slot.
    pub reason: RecoveryReason,
    /// Latest valid journal record, if one was read.
    pub record: Option<SlotStateRecord>,
    /// A TPM answered and its rollback floor is locked for this boot.
    pub tpm_present: bool,
    pub tpm_floor: u64,
    pub effective_floor: u64,
    /// RO's own security version, supplied by the caller.
    pub ro_security_version: u64,
}

impl RoRecovery {
    pub fn handoff(&self, layout: SlotLayout) -> ActiveSlotHandoff {
        ActiveSlotHandoff::from_recovery(
            layout,
            self.reason,
            self.effective_floor,
            self.ro_security_version,
            self.record,
        )
        .with_tpm(self.tpm_present, self.tpm_floor)
    }
}

/// RO must halt; the reason was logged.
///
/// Only two policy classes may halt RO: a TPM policy decision or command fault,
/// or [`RoBelowFloorPolicy::Halt`] with RO below the rollback floor. Every
/// other failure continues in RO recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Halt {
    /// A TPM policy decision or command fault halted RO.
    TpmPolicy(&'static str),
    /// RO's security version is below the effective rollback floor under
    /// [`RoBelowFloorPolicy::Halt`].
    RoBelowFloor,
}

impl Halt {
    pub const fn reason(self) -> &'static str {
        match self {
            Self::TpmPolicy(what) => what,
            Self::RoBelowFloor => "RO security version below rollback floor",
        }
    }
}

/// The stage loader a platform passes to [`run`]: it gets the slot as
/// slot-relative media, the authenticated mainstage descriptor and the
/// memory policy covering [`RoPolicy::stage`].
pub type LoadStage<'l, M, E> = dyn FnMut(&SliceBootMedia<'_, M>, &BootstrapDescriptor, &MemoryPolicy<'_>) -> Result<E, LoadError>
    + 'l;

fn log_tpm_error(label: &str, what: &'static str, err: fstart_driver_tpm::Error) {
    let (kind, code) = match err {
        fstart_driver_tpm::Error::Timeout => ("timeout", 0),
        fstart_driver_tpm::Error::Locality => ("locality", 0),
        fstart_driver_tpm::Error::Protocol => ("protocol", 0),
        fstart_driver_tpm::Error::Response => ("response", 0),
        fstart_driver_tpm::Error::Code(code) => ("code", code),
    };
    fstart_log::error!("{}: {}: {} ({:#x})", label, what, kind, code);
}

fn tpm_halt(label: &str, what: &'static str, err: fstart_driver_tpm::Error) -> Halt {
    log_tpm_error(label, what, err);
    Halt::TpmPolicy(what)
}

fn tpm_policy_halt(label: &str, what: &'static str) -> Halt {
    fstart_log::error!("{}: {}", label, what);
    Halt::TpmPolicy(what)
}

/// Check the RO-below-floor policy and build an RO recovery result.
#[expect(
    clippy::too_many_arguments,
    reason = "the recovery reason and the floors it is decided against"
)]
fn boot_ro(
    label: &str,
    reason: RecoveryReason,
    record: Option<SlotStateRecord>,
    tpm_present: bool,
    tpm_floor: u64,
    effective_floor: u64,
    ro_security_version: u64,
    policy: &RoPolicy,
) -> Result<RoRecovery, Halt> {
    if ro_security_version < effective_floor {
        match policy.ro_below_floor {
            RoBelowFloorPolicy::Boot => {
                fstart_log::warn!(
                    "{}: RO security version {} is below floor {}; booting RO by policy ({})",
                    label,
                    ro_security_version,
                    effective_floor,
                    reason.as_str(),
                );
            }
            RoBelowFloorPolicy::Halt => {
                fstart_log::error!(
                    "{}: RO security version {} is below floor {}; halting by policy ({})",
                    label,
                    ro_security_version,
                    effective_floor,
                    reason.as_str(),
                );
                return Err(Halt::RoBelowFloor);
            }
        }
    } else {
        fstart_log::warn!("{}: continuing in RO recovery ({})", label, reason.as_str(),);
    }
    Ok(RoRecovery {
        reason,
        record,
        tpm_present,
        tpm_floor,
        effective_floor,
        ro_security_version,
    })
}

/// Stream-hash a slot stage entry in place against `descriptor.stored_digest`
/// without copying or decompressing it into its target memory window.
pub fn verify_stage_digest<M: BootMedia + ?Sized>(
    media: &SliceBootMedia<'_, M>,
    descriptor: &BootstrapDescriptor,
) -> Result<(), LoadError> {
    let end = descriptor
        .offset
        .checked_add(descriptor.stored_size)
        .ok_or(LoadError::Bounds)?;
    if end > media.size() as u64 {
        return Err(LoadError::Bounds);
    }
    let mut hasher = Sha256Hasher::new();
    // On the stack of a stage in cache-as-RAM.
    let mut buf = [0u8; 256];
    let mut pos = usize::try_from(descriptor.offset).map_err(|_| LoadError::Bounds)?;
    let mut remaining = usize::try_from(descriptor.stored_size).map_err(|_| LoadError::Bounds)?;
    while remaining > 0 {
        let chunk = remaining.min(buf.len());
        if media
            .read_at(pos, &mut buf[..chunk])
            .map_err(|_| LoadError::Io)?
            != chunk
        {
            return Err(LoadError::Io);
        }
        hasher.update(&buf[..chunk]);
        pos += chunk;
        remaining -= chunk;
    }
    if hasher.finalize() != descriptor.stored_digest {
        return Err(LoadError::StoredDigest);
    }
    Ok(())
}

/// [`LoadStage`] for [`StageStart::Stored`]: check the stage where it is and
/// leave it to the platform to map or copy it.
pub fn verify_stored_stage<M: BootMedia + ?Sized>(
    media: &SliceBootMedia<'_, M>,
    descriptor: &BootstrapDescriptor,
    _: &MemoryPolicy<'_>,
) -> Result<BootstrapDescriptor, LoadError> {
    verify_stage_digest(media, descriptor)?;
    Ok(*descriptor)
}

/// Authenticate a slot's `Root` (at least `min_sec_version`, and
/// `expected_digest` when given), check its stages against `stages`, and
/// stream-hash each against its digest.
fn verify_slot_bootable<M: BootMedia + ?Sized>(
    media: &M,
    extent: SlotExtent,
    base_policy: &RootPolicy<'_>,
    min_sec_version: u64,
    expected_digest: Option<&[u8; 32]>,
    stages: &SlotContract,
) -> Option<(AuthenticatedRoot, [u8; 32], BootstrapDescriptor)> {
    let slice = SliceBootMedia::new(media, extent.offset as usize, extent.size as usize)?;
    let policy = RootPolicy {
        image_family: base_policy.image_family,
        minimum_security_version: base_policy.minimum_security_version.max(min_sec_version),
        image_size: extent.size as u64,
        max_directory_size: base_policy.max_directory_size,
        keys: base_policy.keys,
    };
    let (root, digest) = read_boot_root_with_digest(&slice, 0, &policy).ok()?;
    if root.root().security_version < min_sec_version
        || expected_digest.is_some_and(|expected| digest != *expected)
    {
        return None;
    }
    let descriptor = stages.admit(root.root(), |stage| {
        verify_stage_digest(&slice, stage).is_ok()
    })?;
    Some((root, digest, descriptor))
}

fn load_slot<M: BootMedia + ?Sized, E>(
    media: &M,
    extent: SlotExtent,
    descriptor: &BootstrapDescriptor,
    stage: &StageContract,
    load: &mut LoadStage<'_, M, E>,
) -> Result<E, LoadError> {
    let slice = SliceBootMedia::new(media, extent.offset as usize, extent.size as usize)
        .ok_or(LoadError::Bounds)?;
    let writable = [MemoryWindow {
        start: stage.load_addr,
        size: stage.capacity,
    }];
    let policy = MemoryPolicy {
        writable: &writable,
        reserved: &[],
        entry_alignment: 1,
    };
    load(&slice, descriptor, &policy)
}

fn trust_policy(trust: &TrustBlock, floor: u64) -> RootPolicy<'_> {
    RootPolicy {
        image_family: trust.image_family,
        minimum_security_version: trust.minimum_security_version.get().max(floor),
        image_size: 0,
        max_directory_size: MAX_DIRECTORY_SIZE,
        keys: trust.valid_keys(),
    }
}

/// Read the rollback floor, or define it on the factory boot.
///
/// Returns `Ok(None)` when the NV index is not yet defined, provisioning is
/// allowed, and either no journal scan is available or no authentic RW slot
/// exists: RO falls back to itself without creating or advancing the TPM floor.
fn read_or_provision_floor<M: BootMedia + ?Sized, T: Transport + ?Sized>(
    label: &str,
    tpm: &mut T,
    policy: &RoPolicy,
    trust: &TrustBlock,
    layout: SlotLayout,
    media: &M,
    scan: Option<&JournalScan>,
) -> Result<Option<u64>, Halt> {
    let code = match tpm20::read_rollback_floor(tpm, policy.rollback_nv_index) {
        Ok(floor) => {
            fstart_log::info!("{}: TPM rollback floor = {}", label, floor);
            return Ok(Some(floor));
        }
        Err(fstart_driver_tpm::Error::Code(code))
            if tpm20::rc::base(code) == tpm20::rc::HANDLE
                || code == tpm20::rc::NV_UNINITIALIZED =>
        {
            code
        }
        Err(e) => return Err(tpm_halt(label, "TPM rollback floor read failed", e)),
    };
    if !policy.tpm.provision() {
        return Err(tpm_policy_halt(
            label,
            "TPM rollback NV index undefined on provisioned device",
        ));
    }
    let Some(scan) = scan else {
        return Ok(None);
    };
    let can_provision = match scan.status {
        ScanStatus::Valid { record, .. } => {
            !record.is_tpm_enrolled()
                && !matches!(
                    record.phase,
                    Phase::FloorPending | Phase::Syncing | Phase::Recovery
                )
        }
        ScanStatus::Blank => !policy.provisioned,
        ScanStatus::Corrupt | ScanStatus::Conflict => false,
    };
    if !can_provision {
        return Err(tpm_policy_halt(
            label,
            "TPM rollback NV index undefined on provisioned device",
        ));
    }
    // The initial floor comes from the lowest `security_version` among all
    // authenticated bootable slots (never from unauthenticated journal bytes),
    // so late TPM enrollment on an optional-TPM board with differing valid
    // A/B slots never orphans its fallback.
    let min = trust.minimum_security_version.get();
    let base = trust_policy(trust, min);
    let mut initial: Option<u64> = None;
    for slot in [Slot::A, Slot::B] {
        let Some(extent) = layout.extent(slot) else {
            continue;
        };
        if let Some((root, _, _)) =
            verify_slot_bootable(media, extent, &base, min, None, &policy.stages)
        {
            let sec = root.root().security_version.max(min);
            initial = Some(match initial {
                Some(cur) => cur.min(sec),
                None => sec,
            });
        }
    }
    let Some(initial) = initial else {
        fstart_log::warn!(
            "{}: no authentic RW slot to provision TPM floor; falling back to RO",
            label,
        );
        return Ok(None);
    };
    let provisioned = if code == tpm20::rc::NV_UNINITIALIZED {
        tpm20::resume_uninitialized_rollback_floor(tpm, policy.rollback_nv_index, initial)
    } else {
        tpm20::provision_rollback_floor(tpm, policy.rollback_nv_index, initial)
    };
    let floor = provisioned.map_err(|e| tpm_halt(label, "TPM rollback provisioning failed", e))?;
    fstart_log::info!("{}: provisioned TPM rollback floor = {}", label, floor);
    Ok(Some(floor))
}

/// Advance the floor for a `FloorPending` record once every slot holds the
/// confirmed image, then append the finalizing `Stable`. Returns the floor.
#[expect(
    clippy::too_many_arguments,
    reason = "the TPM, the flash and the journal the floor is finalized in"
)]
fn finalize_floor<F, M, T>(
    label: &str,
    tpm: &mut T,
    policy: &RoPolicy,
    trust: &TrustBlock,
    layout: SlotLayout,
    flash: &mut F,
    media: &M,
    scan: &mut JournalScan,
    record: SlotStateRecord,
    mut floor: u64,
) -> Result<u64, Halt>
where
    F: FlashRegion + ?Sized,
    M: BootMedia + ?Sized,
    T: Transport + ?Sized,
{
    let finalize = if record.sec_version <= floor {
        // A power cut hit after the NV write and before the journal append.
        true
    } else {
        let base = trust_policy(trust, floor);
        let holds_confirmed = |slot| {
            layout.extent(slot).is_some_and(|extent| {
                verify_slot_bootable(
                    media,
                    extent,
                    &base,
                    record.sec_version,
                    Some(&record.root_digest),
                    &policy.stages,
                )
                .is_some()
            })
        };
        let slots_ready = if layout.is_ab() {
            record.is_sync_done() && holds_confirmed(Slot::A) && holds_confirmed(Slot::B)
        } else {
            holds_confirmed(Slot::A)
        };
        if !slots_ready {
            fstart_log::warn!(
                "{}: FloorPending skipped (slots not synced/verified)",
                label
            );
            // If the active slot is intact but its peer is damaged, revert to
            // `Syncing` so RW repairs the peer instead of stranding `FloorPending`.
            if layout.is_ab()
                && holds_confirmed(record.active_slot)
                && let Some(syncing) = record.next_syncing()
            {
                let _ = append_ro(flash, layout, scan, &syncing);
            }
            false
        } else {
            match tpm20::advance_rollback_floor(tpm, policy.rollback_nv_index, record.sec_version) {
                Ok(FloorAdvance::Advanced(f) | FloorAdvance::AlreadyAtOrAbove(f)) => {
                    floor = f;
                    fstart_log::info!("{}: TPM rollback floor advanced to {}", label, floor);
                    true
                }
                Err(e) => {
                    log_tpm_error(label, "TPM rollback floor advance failed", e);
                    // Re-read so an ambiguous write/verify error cannot leave the
                    // floor this boot enforces stale relative to the TPM.
                    floor = tpm20::read_rollback_floor(tpm, policy.rollback_nv_index)
                        .map_err(|e| tpm_halt(label, "TPM floor re-read failed", e))?;
                    floor >= record.sec_version
                }
            }
        }
    };
    if finalize && let Some(finalized) = record.next_floor_finalized() {
        if append_ro(flash, layout, scan, &finalized) {
            fstart_log::info!("{}: slot state finalized to Stable", label);
        } else {
            fstart_log::warn!(
                "{}: TPM floor is final but the SLOT_STATE append failed; RW repairs it",
                label,
            );
        }
    }
    Ok(floor)
}

enum TpmOutcome {
    /// No TPM floor is active (policy disabled, or optional TPM absent).
    None,
    /// A TPM answered and its rollback floor NV index was read and write-locked.
    Locked { floor: u64 },
    /// A TPM answered, started and self-tested, but its NV index is not yet
    /// defined and could not be provisioned. Caller must continue in RO.
    Unprovisioned,
}

/// Start, self-test, read (or provision/advance when a journal scan exists),
/// and write-lock the TPM rollback floor, or enforce absent-TPM policy.
#[expect(
    clippy::too_many_arguments,
    reason = "the TPM, the flash and the journal it is initialized against"
)]
fn init_tpm<F, M, T>(
    label: &str,
    policy: &RoPolicy,
    trust: &TrustBlock,
    layout: SlotLayout,
    flash: &mut F,
    media: &M,
    mut scan: Option<&mut JournalScan>,
    tpm: Option<&mut T>,
) -> Result<TpmOutcome, Halt>
where
    F: FlashRegion + ?Sized,
    M: BootMedia + ?Sized,
    T: Transport + ?Sized,
{
    if !policy.tpm.enabled() {
        fstart_log::info!("{}: TPM rollback floor disabled by board policy", label);
        return Ok(TpmOutcome::None);
    }

    if let Some(tpm) = tpm {
        match tpm20::startup(tpm, StartupType::Clear) {
            Ok(()) | Err(fstart_driver_tpm::Error::Code(tpm20::rc::INITIALIZE)) => {}
            Err(e) => return Err(tpm_halt(label, "TPM2_Startup failed", e)),
        }
        tpm20::self_test(tpm, false).map_err(|e| tpm_halt(label, "TPM2_SelfTest failed", e))?;
        let Some(mut floor) =
            read_or_provision_floor(label, tpm, policy, trust, layout, media, scan.as_deref())?
        else {
            return Ok(TpmOutcome::Unprovisioned);
        };
        if let Some(scan) = scan.as_deref_mut() {
            if let Some(record) = scan.record()
                && record.phase == Phase::FloorPending
            {
                floor = finalize_floor(
                    label, tpm, policy, trust, layout, flash, media, scan, record, floor,
                )?;
            }
            if let Some(enrolled) = scan.record().and_then(|r| r.next_tpm_enrolled()) {
                if append_ro(flash, layout, scan, &enrolled) {
                    fstart_log::info!("{}: TPM enrollment recorded in SLOT_STATE", label);
                } else {
                    fstart_log::warn!("{}: could not record TPM enrollment", label);
                }
            }
        }
        tpm20::lock_rollback_floor(tpm, policy.rollback_nv_index)
            .map_err(|e| tpm_halt(label, "failed to lock TPM rollback floor", e))?;
        fstart_log::info!("{}: TPM rollback floor locked", label);
        return Ok(TpmOutcome::Locked { floor });
    }

    if policy.tpm.required() {
        return Err(tpm_policy_halt(label, "required FIFO TPM 2.0 absent"));
    }
    // Floor work pending, or a board that enrolled a TPM: a TPM that stopped
    // answering must not silently drop the floor to the RO minimum. (The
    // journal is not authenticated: this catches faults, not a physical
    // attacker rewriting SLOT_STATE.)
    if let Some(record) = scan.as_deref().and_then(JournalScan::record) {
        if matches!(record.phase, Phase::FloorPending | Phase::Syncing) {
            fstart_log::error!(
                "{}: SLOT_STATE has a floor advance pending (sec={}) but no TPM answered",
                label,
                record.sec_version,
            );
            return Err(Halt::TpmPolicy("TPM missing with a floor advance pending"));
        }
        if record.is_tpm_enrolled() {
            if policy.tpm.halt_on_removal() {
                return Err(tpm_policy_halt(
                    label,
                    "TPM enrolled in SLOT_STATE but none answered",
                ));
            }
            fstart_log::warn!(
                "{}: previously enrolled header TPM absent; falling back to RO minimum floor",
                label,
            );
        }
    }
    fstart_log::warn!(
        "{}: no FIFO TPM 2.0; hardware anti-rollback unavailable",
        label
    );
    Ok(TpmOutcome::None)
}

/// Run the RO stage: TPM floor, slot selection, stage loading and RO fallback.
///
/// `ro_security_version` is RO's own security version, checked against the
/// effective rollback floor if RO must boot itself ([`RoBelowFloorPolicy`]).
/// `flash` addresses the `SLOT_STATE` sectors by absolute flash offset and
/// `media` maps the slots and ends where RO starts. `tpm` is the probed TPM 2.0
/// FIFO transport, if one answered. `load` places the stage ([`LoadStage`]).
#[expect(
    clippy::too_many_arguments,
    reason = "the RO stage's devices and policy"
)]
pub fn run<F, M, T, E>(
    label: &str,
    layout: SlotLayout,
    trust: &TrustBlock,
    ro_security_version: u64,
    policy: &RoPolicy,
    flash: &mut F,
    media: &M,
    tpm: Option<&mut T>,
    load: &mut LoadStage<'_, M, E>,
) -> Result<RoBoot<E>, Halt>
where
    F: FlashRegion + ?Sized,
    M: BootMedia + ?Sized,
    T: Transport + ?Sized,
{
    let mut scan: Result<JournalScan, RecoveryReason> =
        if u32::try_from(media.size()).map_or(true, |size| layout.validate(size).is_err()) {
            fstart_log::error!("{}: invalid A/B slot layout", label);
            Err(RecoveryReason::InvalidLayout)
        } else {
            let (s0, s1) = layout.state_sectors();
            scan_journal_flash(flash, s0, s1).map_err(|_| {
                fstart_log::error!("{}: SLOT_STATE read failed", label);
                RecoveryReason::JournalReadError
            })
        };

    let tpm_outcome = init_tpm(
        label,
        policy,
        trust,
        layout,
        flash,
        media,
        scan.as_mut().ok(),
        tpm,
    )?;

    let (tpm_present, tpm_floor) = match tpm_outcome {
        TpmOutcome::Locked { floor } => (true, floor),
        TpmOutcome::None => (false, 0),
        TpmOutcome::Unprovisioned => {
            let (reason, record) = match &scan {
                Ok(scan) => (RecoveryReason::NoValidRwSlot, scan.record()),
                Err(reason) => (*reason, None),
            };
            let effective_floor = trust.minimum_security_version.get();
            return boot_ro(
                label,
                reason,
                record,
                false,
                0,
                effective_floor,
                ro_security_version,
                policy,
            )
            .map(RoBoot::Ro);
        }
    };

    let effective_floor = trust.minimum_security_version.get().max(tpm_floor);
    let mut scan = match scan {
        Ok(scan) => scan,
        Err(reason) => {
            return boot_ro(
                label,
                reason,
                None,
                tpm_present,
                tpm_floor,
                effective_floor,
                ro_security_version,
                policy,
            )
            .map(RoBoot::Ro);
        }
    };

    let root_policy = trust_policy(trust, tpm_floor);
    let decision = select_slot_scanned(
        layout,
        SelectorPolicy {
            provisioned: policy.provisioned,
        },
        flash,
        media,
        &root_policy,
        &mut scan,
    );
    let (slot, extent, root, root_digest, mut record, trial_active, sync_pending, journal_rebuild) =
        match decision {
            SlotDecision::BootRw {
                slot,
                extent,
                root,
                root_digest,
                record,
                trial_active,
                sync_pending,
                journal_rebuild,
            } => (
                slot,
                extent,
                root,
                root_digest,
                record,
                trial_active,
                sync_pending,
                journal_rebuild,
            ),
            SlotDecision::BootRecovery(reason) => {
                return boot_ro(
                    label,
                    reason,
                    scan.record(),
                    tpm_present,
                    tpm_floor,
                    effective_floor,
                    ro_security_version,
                    policy,
                )
                .map(RoBoot::Ro);
            }
        };
    fstart_log::info!(
        "{}: selected slot {} fw={} sec={} floor={} trial={} sync={}",
        label,
        slot.name(),
        root.root().fw_version,
        root.root().security_version,
        effective_floor,
        u8::from(trial_active),
        u8::from(sync_pending),
    );
    if journal_rebuild.is_some() {
        fstart_log::warn!(
            "{}: SLOT_STATE unusable; booting the only unambiguous slot, RW rebuilds the journal",
            label,
        );
    }

    let contract = &policy.stages.entry;
    // The loader checks the stage it loads. The others are checked here: what
    // they do is too late to fall back.
    let primary = SliceBootMedia::new(media, extent.offset as usize, extent.size as usize)
        .and_then(|slice| {
            policy.stages.admit(root.root(), |stage| {
                (stage.role, stage.load_addr) == (contract.role, contract.load_addr)
                    || verify_stage_digest(&slice, stage).is_ok()
            })
        })
        .ok_or(LoadError::StoredDigest)
        .and_then(|descriptor| load_slot(media, extent, &descriptor, contract, load));
    let primary_err = match primary {
        Ok(stage) => {
            return Ok(RoBoot::Rw(RwBoot {
                slot,
                extent,
                root,
                root_digest,
                record,
                trial_active,
                sync_pending,
                journal_rebuild,
                tpm_present,
                tpm_floor,
                effective_floor,
                stage,
            }));
        }
        Err(err) => err,
    };

    fstart_log::error!(
        "{}: slot {} stage load failed ({:?}); checking journal fallback",
        label,
        slot.name(),
        primary_err,
    );
    // Active slot failed at load: try the journal-permitted RW fallback slot
    // next (never past `Syncing` or `Recovery`, never below the record's own
    // version outside a trial), then fall back to RO if none is usable.
    if let Some(current) = record
        && let Some(fallback) = RwSlot::from_slot(current.fallback_slot)
        && layout.is_ab()
        && fallback != slot
        && let Some(fb_extent) = layout.extent(fallback.as_slot())
    {
        let fallback_floor = if trial_active {
            effective_floor
        } else {
            effective_floor.max(current.sec_version)
        };
        if let Some((fb_root, fb_digest, fb_descriptor)) = verify_slot_bootable(
            media,
            fb_extent,
            &root_policy,
            fallback_floor,
            None,
            &policy.stages,
        ) && let Some(fb_record) = current.next_load_fallback(
            fb_root.root().fw_version,
            fb_root.root().security_version,
            &fb_digest,
        ) && let Ok(stage) = load_slot(media, fb_extent, &fb_descriptor, contract, load)
        {
            if !append_ro(flash, layout, &mut scan, &fb_record) {
                fstart_log::error!("{}: failed to persist fallback SLOT_STATE record", label);
                return boot_ro(
                    label,
                    RecoveryReason::JournalWriteError,
                    record,
                    tpm_present,
                    tpm_floor,
                    effective_floor,
                    ro_security_version,
                    policy,
                )
                .map(RoBoot::Ro);
            }
            fstart_log::warn!(
                "{}: fell back to journal slot {} fw={} sec={}",
                label,
                fallback.name(),
                fb_root.root().fw_version,
                fb_root.root().security_version,
            );
            return Ok(RoBoot::Rw(RwBoot {
                slot: fallback,
                extent: fb_extent,
                root: fb_root,
                root_digest: fb_digest,
                record: Some(fb_record),
                trial_active: false,
                sync_pending: fb_record.phase == Phase::Syncing,
                journal_rebuild: None,
                tpm_present,
                tpm_floor,
                effective_floor,
                stage,
            }));
        }
    } else if record.is_none()
        && layout.is_ab()
        && let Some(fallback) = match journal_rebuild {
            // Factory bring-up with a blank journal: Slot A failed stage
            // verification/load, so try Slot B next.
            None if slot == RwSlot::A => Some(RwSlot::B),
            // Unusable journal where both slots held the same Root: Slot A's
            // stage was damaged, so fall back to Slot B without an RW fallback.
            Some(peer) => RwSlot::from_slot(peer).filter(|&fb| fb != slot),
            _ => None,
        }
        && let Some(fb_extent) = layout.extent(fallback.as_slot())
    {
        let expected_digest = journal_rebuild.map(|_| &root_digest);
        if let Some((fb_root, fb_digest, fb_descriptor)) = verify_slot_bootable(
            media,
            fb_extent,
            &root_policy,
            effective_floor,
            expected_digest,
            &policy.stages,
        ) && let Ok(stage) = load_slot(media, fb_extent, &fb_descriptor, contract, load)
        {
            fstart_log::warn!(
                "{}: fell back to slot {} fw={} sec={}",
                label,
                fallback.name(),
                fb_root.root().fw_version,
                fb_root.root().security_version,
            );
            return Ok(RoBoot::Rw(RwBoot {
                slot: fallback,
                extent: fb_extent,
                root: fb_root,
                root_digest: fb_digest,
                record: None,
                trial_active: false,
                sync_pending: false,
                journal_rebuild: journal_rebuild.map(|_| Slot::Recovery),
                tpm_present,
                tpm_floor,
                effective_floor,
                stage,
            }));
        }
    }

    // No usable RW fallback: retire an unloadable trial to Recovery if
    // possible, then continue in RO.
    if trial_active
        && let Some(next) = record.and_then(|r| r.next_trial_exhausted_to_recovery())
        && append_ro(flash, layout, &mut scan, &next)
    {
        record = Some(next);
    }
    boot_ro(
        label,
        RecoveryReason::NoValidRwSlot,
        record,
        tpm_present,
        tpm_floor,
        effective_floor,
        ro_security_version,
        policy,
    )
    .map(RoBoot::Ro)
}

/// The flash of the slots' state. One whose driver did not open fails every
/// access, so that RO goes on as after any other journal it cannot read.
struct MaybeOpen<F>(Option<F>);

impl<F: FlashRegion> MaybeOpen<F> {
    fn flash(&mut self) -> Result<&mut F, ServiceError> {
        self.0.as_mut().ok_or(ServiceError::NotInitialized)
    }
}

impl<F: FlashRegion> FlashRegion for MaybeOpen<F> {
    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), ServiceError> {
        self.flash()?.read(offset, bytes)
    }
    fn program(&mut self, offset: u32, bytes: &[u8]) -> Result<(), ServiceError> {
        self.flash()?.program(offset, bytes)
    }
    fn erase(&mut self, offset: u32, length: u32) -> Result<(), ServiceError> {
        self.flash()?.erase(offset, length)
    }
}

impl BootRegion {
    /// The signed root of the slot this boot runs from, which has to be the one
    /// RO authenticated. `None` in RO. `flash` is [`SlotView::media`].
    pub fn root<M: BootMedia + ?Sized>(
        &self,
        flash: &M,
    ) -> Result<Option<[u8; ROOT_SIZE]>, &'static str> {
        let (Some(slot), Some(handoff)) = (self.rw_slot(), self.handoff()) else {
            return Ok(None);
        };
        let extent = (handoff.layout())
            .and_then(|layout| layout.extent(slot.as_slot()))
            .ok_or("slot handoff")?;
        let mut root = [0; ROOT_SIZE];
        crate::boot::read_exact(flash, extent.offset.into(), &mut root).map_err(|_| "slot root")?;
        if fstart_crypto::digest::hash_sha256(&root) != handoff.root_digest {
            return Err("slot root is not the one RO checked");
        }
        Ok(Some(root))
    }
}

/// The flash with the slots, as the CPU sees it.
pub struct SlotView<'a, M> {
    pub layout: SlotLayout,
    /// The flash from the offset the layout counts from up to RO.
    pub media: &'a M,
    /// The CPU address of that offset.
    pub base: u64,
    /// RO's own FFS.
    pub ro_ffs: Range,
}

/// The region this boot runs from. With `handoff`, which RO left for this
/// image, that is the slot in it. Otherwise this is RO: [`run`], then `enter`,
/// which leaves to the slot, or on in RO. `open` gives RO the flash of the
/// slots' state; without it RO goes on as recovery. Halt on an error.
#[expect(
    clippy::too_many_arguments,
    reason = "the RO stage's devices and policy"
)]
pub fn resolve<F, M, T, E>(
    label: &str,
    view: &SlotView<'_, M>,
    handoff: Option<ActiveSlotHandoff>,
    trust: Option<&TrustBlock>,
    policy: &RoPolicy,
    open: impl FnOnce() -> Result<F, &'static str>,
    tpm: Option<&mut T>,
    load: &mut LoadStage<'_, M, E>,
    enter: impl FnOnce(&RwBoot<E>) -> Result<Infallible, &'static str>,
) -> Result<BootRegion, &'static str>
where
    F: FlashRegion,
    M: BootMedia,
    T: Transport + ?Sized,
{
    let &SlotView {
        layout,
        media,
        base,
        ro_ffs,
    } = view;
    if let Some(handoff) = handoff {
        let region = u32::try_from(media.size())
            .ok()
            .and_then(|size| BootRegion::from_rw_handoff(handoff, layout, base, size))
            .ok_or("slot handoff")?;
        region.root(media)?;
        return Ok(region);
    }
    let trust = trust.ok_or("trust policy")?;
    let version = trust.minimum_security_version.get();
    let mut flash = MaybeOpen(open().map_or_else(
        |what| {
            fstart_log::error!("{}: {} failed, no slot state", label, what);
            None
        },
        Some,
    ));
    match run(
        label, layout, trust, version, policy, &mut flash, media, tpm, load,
    )
    .map_err(Halt::reason)?
    {
        RoBoot::Ro(ro) => Ok(BootRegion::recovery(ro_ffs, ro.handoff(layout), ro.reason)),
        RoBoot::Rw(rw) => {
            fstart_log::info!("{}: entering slot {}", label, rw.slot.name());
            fstart_log::flush();
            match enter(&rw)? {}
        }
    }
}

#[cfg(test)]
#[path = "ro_tests.rs"]
mod tests;
