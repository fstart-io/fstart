// SPDX-License-Identifier: MIT OR Apache-2.0
//! RO stage of RO/A/B firmware updates.

use fstart_core::ffs::trust::TrustBlock;
use fstart_core::services::{BootMedia, FlashRegion};
use fstart_crypto::digest::Sha256Hasher;
use fstart_driver_tpm::Transport;
use fstart_driver_tpm::tpm20::{self, StartupType};
use fstart_ffs::mark;
pub use fstart_ffs::root::BootstrapDescriptor;
use fstart_ffs::root::{AuthenticatedRoot, RootPolicy};
pub use fstart_ffs::root::{StageContract, StageStart};
use fstart_ffs::slot_state::{
    JournalScan, Slot, SlotExtent, SlotLayout, SlotStateRecord, scan_journal_flash,
};

use super::{
    ActiveSlotHandoff, RecoveryReason, RwSlot, SelectorPolicy, SlotDecision, append_ro,
    select_slot_scanned,
};
use crate::boot::{LoadError, MemoryPolicy, MemoryWindow};
use crate::root::{MAX_DIRECTORY_SIZE, SliceBootMedia, read_boot_root_with_digest};

/// Whether RO keeps the lowest security version it accepts in a TPM 2.0.
///
/// With a TPM it does so in either case. If RO can't read, define or lock the
/// NV index, the boot stops. If it can't raise the version, the old one stays.
/// The settings differ if there is no TPM 2.0. RO defines the index if it is
/// missing, so a replaced TPM starts at RO's own minimum.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TpmFloorPolicy {
    #[default]
    Disabled,
    /// Boot without. RO can't know that there was a TPM before: who can take
    /// it out can start an older release.
    IfPresent,
    /// Halt without.
    Required,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RoBelowFloorPolicy {
    #[default]
    Boot,
    Halt,
}

#[derive(Debug, Clone, Copy)]
pub struct RoPolicy {
    /// Flash bytes the slot layout must fit in (RO excluded).
    pub flash_capacity: u32,
    pub provisioned: bool,
    pub tpm: TpmFloorPolicy,
    pub rollback_nv_index: u32,
    pub stage: StageContract,
    /// [`RoBelowFloorPolicy::Halt`] also keeps the TPM's minimum from rising
    /// above RO's version: without a slot, nothing could start any more.
    pub ro_below_floor: RoBelowFloorPolicy,
}

#[derive(Debug, Clone, Copy)]
#[expect(
    clippy::large_enum_variant,
    reason = "no_std: returned once per boot, no heap to Box"
)]
pub enum RoBoot<E> {
    Rw(RwBoot<E>),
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
    pub journal_rebuild: Option<Slot>,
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
            self.journal_rebuild,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoRecovery {
    pub reason: RecoveryReason,
    pub record: Option<SlotStateRecord>,
    pub effective_floor: u64,
    pub ro_security_version: u64,
}

impl RoRecovery {
    pub fn handoff(&self, layout: SlotLayout) -> ActiveSlotHandoff {
        ActiveSlotHandoff::from_recovery(
            layout,
            self.effective_floor,
            self.ro_security_version,
            self.record,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Halt {
    TpmPolicy(&'static str),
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
fn boot_ro(
    label: &str,
    reason: RecoveryReason,
    record: Option<SlotStateRecord>,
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
    let mut buf = [0u8; 4096];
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
/// `expected_digest` when given), check its mainstage descriptor against
/// `stage`, and stream-hash the stored stage against its digest.
fn verify_slot_bootable<M: BootMedia + ?Sized>(
    media: &M,
    extent: SlotExtent,
    base_policy: &RootPolicy<'_>,
    min_sec_version: u64,
    expected_digest: Option<&[u8; 32]>,
    stage: &StageContract,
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
    let descriptor = stage.mainstage(root.root())?;
    verify_stage_digest(&slice, &descriptor).ok()?;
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

/// The lowest security version of the slots, if every one of them is valid,
/// marked as booted well, and at least at `minimum`.
fn confirmed_version<M: BootMedia + ?Sized>(
    media: &M,
    layout: SlotLayout,
    trust: &TrustBlock,
    stage: &StageContract,
    minimum: u64,
) -> Option<u64> {
    let policy = trust_policy(trust, minimum);
    let mut lowest = u64::MAX;
    for extent in [Slot::A, Slot::B].map(|slot| layout.extent(slot)) {
        let Some(extent) = extent else { continue };
        // The version is checked first: a boot with nothing to raise does not
        // hash the stages.
        let (root, digest, _) = verify_slot_bootable(media, extent, &policy, minimum, None, stage)?;
        let mut marks = [0; mark::MARKS_SIZE];
        let at = extent.offset as usize + mark::MARKS_OFFSET;
        let read = media.read_at(at, &mut marks).ok()?;
        (read == marks.len()).then(|| mark::counter(&marks, &digest))??;
        lowest = lowest.min(root.root().security_version);
    }
    Some(lowest)
}

/// Read the TPM's minimum security version, raise it to that of the slots
/// ([`confirmed_version`]), and lock it. Nothing that runs later can write or
/// delete it: its index is write-locked and the platform hierarchy is off.
///
/// No slot is refused by a raise, as each has at least that version. `None`
/// without a TPM. The caller releases the TPM.
fn init_tpm<M: BootMedia + ?Sized, T: Transport + ?Sized>(
    label: &str,
    policy: &RoPolicy,
    trust: &TrustBlock,
    ro_security_version: u64,
    layout: Option<SlotLayout>,
    media: &M,
    tpm: Option<&mut T>,
) -> Result<Option<u64>, Halt> {
    let started = match tpm {
        Some(tpm) => match tpm20::startup(tpm, StartupType::Clear) {
            Ok(()) | Err(fstart_driver_tpm::Error::Code(tpm20::rc::INITIALIZE)) => Some(tpm),
            // A TPM 1.2.
            Err(fstart_driver_tpm::Error::Code(tpm20::rc::BAD_TAG)) => None,
            Err(e) => return Err(tpm_halt(label, "TPM2_Startup failed", e)),
        },
        None => None,
    };
    let Some(tpm) = started else {
        if policy.tpm == TpmFloorPolicy::Required {
            return Err(tpm_policy_halt(label, "required TPM 2.0 absent"));
        }
        fstart_log::warn!("{}: no TPM 2.0, older releases are not refused", label);
        return Ok(None);
    };
    tpm20::self_test(tpm, false).map_err(|e| tpm_halt(label, "TPM2_SelfTest failed", e))?;

    let index = policy.rollback_nv_index;
    let minimum = trust.minimum_security_version.get();
    let floor = match tpm20::read_rollback_floor(tpm, index) {
        Err(fstart_driver_tpm::Error::Code(code)) if tpm20::rc::base(code) == tpm20::rc::HANDLE => {
            tpm20::provision_rollback_floor(tpm, index, minimum)
        }
        // Power failed between defining the index and writing it.
        Err(fstart_driver_tpm::Error::Code(tpm20::rc::NV_UNINITIALIZED)) => {
            tpm20::resume_uninitialized_rollback_floor(tpm, index, minimum)
        }
        floor => floor,
    };
    let mut floor = floor.map_err(|e| tpm_halt(label, "TPM rollback floor unusable", e))?;

    let limit = match policy.ro_below_floor {
        RoBelowFloorPolicy::Boot => u64::MAX,
        RoBelowFloorPolicy::Halt => ro_security_version,
    };
    if floor < limit
        && let Some(layout) = layout
        && let Some(version) = confirmed_version(media, layout, trust, &policy.stage, floor + 1)
    {
        floor = match tpm20::advance_rollback_floor(tpm, index, version.min(limit)) {
            Ok(floor) => floor,
            // The answer may be lost, and not the write.
            Err(e) => {
                log_tpm_error(label, "TPM rollback floor not raised", e);
                tpm20::read_rollback_floor(tpm, index)
                    .map_err(|e| tpm_halt(label, "TPM rollback floor unusable", e))?
            }
        };
    }
    tpm20::lock_rollback_floor(tpm, index)
        .and_then(|()| tpm20::lock_platform_hierarchy(tpm))
        .map_err(|e| tpm_halt(label, "failed to lock TPM rollback floor", e))?;
    fstart_log::info!("{}: TPM rollback floor = {}, locked", label, floor);
    Ok(Some(floor))
}

/// Run the RO stage: TPM floor, slot selection, stage loading and RO fallback.
///
/// `ro_security_version` is RO's own security version, checked against the
/// effective rollback floor if RO must boot itself ([`RoBelowFloorPolicy`]).
/// `flash` addresses the `SLOT_STATE` sectors by absolute flash offset and
/// `media` maps the slots. `tpm` is the probed TPM 2.0 FIFO transport, if
/// one answered. `load` places the stage ([`LoadStage`]).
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
    mut tpm: Option<&mut T>,
    load: &mut LoadStage<'_, M, E>,
) -> Result<RoBoot<E>, Halt>
where
    F: FlashRegion + ?Sized,
    M: BootMedia + ?Sized,
    T: Transport + ?Sized,
{
    let scan: Result<JournalScan, RecoveryReason> =
        if layout.validate(policy.flash_capacity).is_err() {
            fstart_log::error!("{}: invalid A/B slot layout", label);
            Err(RecoveryReason::InvalidLayout)
        } else {
            let (s0, s1) = layout.state_sectors();
            scan_journal_flash(flash, s0, s1).map_err(|_| {
                fstart_log::error!("{}: SLOT_STATE read failed", label);
                RecoveryReason::JournalReadError
            })
        };

    let mut tpm_floor = 0;
    if policy.tpm == TpmFloorPolicy::Disabled {
        fstart_log::info!("{}: TPM rollback floor disabled by board policy", label);
    } else {
        // An unreadable journal says nothing about the slots.
        let bad_layout = scan.as_ref().err() == Some(&RecoveryReason::InvalidLayout);
        let slots = (!bad_layout).then_some(layout);
        let ro = ro_security_version;
        let floor = init_tpm(label, policy, trust, ro, slots, media, tpm.as_deref_mut());
        // The slot or the payload claims it again.
        if let Some(tpm) = tpm {
            tpm.release();
        }
        tpm_floor = floor?.unwrap_or_default();
    }

    let effective_floor = trust.minimum_security_version.get().max(tpm_floor);
    let mut scan = match scan {
        Ok(scan) => scan,
        Err(reason) => {
            return boot_ro(
                label,
                reason,
                None,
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
    let (slot, extent, root, root_digest, mut record, trial_active, journal_rebuild) =
        match decision {
            SlotDecision::BootRw {
                slot,
                extent,
                root,
                root_digest,
                record,
                trial_active,
                journal_rebuild,
            } => (
                slot,
                extent,
                root,
                root_digest,
                record,
                trial_active,
                journal_rebuild,
            ),
            SlotDecision::BootRecovery(reason) => {
                return boot_ro(
                    label,
                    reason,
                    scan.record(),
                    effective_floor,
                    ro_security_version,
                    policy,
                )
                .map(RoBoot::Ro);
            }
        };
    fstart_log::info!(
        "{}: selected slot {} fw={} sec={} floor={} trial={}",
        label,
        slot.name(),
        root.root().fw_version,
        root.root().security_version,
        effective_floor,
        u8::from(trial_active),
    );
    if journal_rebuild.is_some() {
        fstart_log::warn!(
            "{}: SLOT_STATE unusable; booting the only unambiguous slot, RW rebuilds the journal",
            label,
        );
    }

    let contract = &policy.stage;
    let primary = contract
        .mainstage(root.root())
        .ok_or(LoadError::Bounds)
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
                journal_rebuild,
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
    // next (never past `Recovery`, never below the record's own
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
            contract,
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
                journal_rebuild: None,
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
            contract,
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
                journal_rebuild: journal_rebuild.map(|_| Slot::Recovery),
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
        effective_floor,
        ro_security_version,
        policy,
    )
    .map(RoBoot::Ro)
}

#[cfg(test)]
#[path = "ro_tests.rs"]
mod tests;
