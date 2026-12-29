// SPDX-License-Identifier: MIT OR Apache-2.0
//! RO stage of RO/A/B firmware updates.

use fstart_core::ffs::trust::TrustBlock;
use fstart_core::services::{BootMedia, FlashRegion};
use fstart_crypto::digest::Sha256Hasher;
pub use fstart_ffs::root::BootstrapDescriptor;
use fstart_ffs::root::{AuthenticatedRoot, RootPolicy};
pub use fstart_ffs::root::{StageContract, StageStart};
use fstart_ffs::slot_state::{Slot, SlotExtent, SlotLayout, SlotStateRecord, scan_journal_flash};

use super::{
    ActiveSlotHandoff, RecoveryReason, RwSlot, SelectorPolicy, SlotDecision, append_ro,
    select_slot_scanned,
};
use crate::boot::{LoadError, MemoryPolicy, MemoryWindow};
use crate::root::{MAX_DIRECTORY_SIZE, SliceBootMedia, read_boot_root_with_digest};

#[derive(Debug, Clone, Copy)]
pub struct RoPolicy {
    /// Flash bytes the slot layout must fit in (RO excluded).
    pub flash_capacity: u32,
    pub provisioned: bool,
    pub stage: StageContract,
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
    /// What the platform's loader returned for the stage.
    pub stage: E,
}

impl<E> RwBoot<E> {
    pub fn handoff(&self, layout: SlotLayout) -> ActiveSlotHandoff {
        ActiveSlotHandoff::from_decision(
            layout,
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
    pub ro_security_version: u64,
}

impl RoRecovery {
    pub fn handoff(&self, layout: SlotLayout) -> ActiveSlotHandoff {
        ActiveSlotHandoff::from_recovery(layout, self.ro_security_version, self.record)
    }
}

/// The stage loader a platform passes to [`run`]: it gets the slot as
/// slot-relative media, the authenticated mainstage descriptor and the
/// memory policy covering [`RoPolicy::stage`].
pub type LoadStage<'l, M, E> = dyn FnMut(&SliceBootMedia<'_, M>, &BootstrapDescriptor, &MemoryPolicy<'_>) -> Result<E, LoadError>
    + 'l;

/// Log why RO boots itself and build the recovery result.
fn boot_ro<E>(
    label: &str,
    reason: RecoveryReason,
    record: Option<SlotStateRecord>,
    ro_security_version: u64,
) -> RoBoot<E> {
    fstart_log::warn!("{}: continuing in RO recovery ({})", label, reason.as_str());
    RoBoot::Ro(RoRecovery {
        reason,
        record,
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

fn trust_policy(trust: &TrustBlock) -> RootPolicy<'_> {
    RootPolicy {
        image_family: trust.image_family,
        minimum_security_version: trust.minimum_security_version.get(),
        image_size: 0,
        max_directory_size: MAX_DIRECTORY_SIZE,
        keys: trust.valid_keys(),
    }
}

/// Run the RO stage: slot selection, stage loading and RO fallback.
///
/// `flash` addresses the `SLOT_STATE` sectors by absolute flash offset and
/// `media` maps the slots. `load` places the stage ([`LoadStage`]).
pub fn run<F, M, E>(
    label: &str,
    layout: SlotLayout,
    trust: &TrustBlock,
    policy: &RoPolicy,
    flash: &mut F,
    media: &M,
    load: &mut LoadStage<'_, M, E>,
) -> RoBoot<E>
where
    F: FlashRegion + ?Sized,
    M: BootMedia + ?Sized,
{
    let minimum = trust.minimum_security_version.get();
    if layout.validate(policy.flash_capacity).is_err() {
        fstart_log::error!("{}: invalid A/B slot layout", label);
        return boot_ro(label, RecoveryReason::InvalidLayout, None, minimum);
    }
    let (s0, s1) = layout.state_sectors();
    let Ok(mut scan) = scan_journal_flash(flash, s0, s1) else {
        fstart_log::error!("{}: SLOT_STATE read failed", label);
        return boot_ro(label, RecoveryReason::JournalReadError, None, minimum);
    };

    let root_policy = trust_policy(trust);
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
                return boot_ro(label, reason, scan.record(), minimum);
            }
        };
    fstart_log::info!(
        "{}: selected slot {} fw={} sec={} trial={}",
        label,
        slot.name(),
        root.root().fw_version,
        root.root().security_version,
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
            return RoBoot::Rw(RwBoot {
                slot,
                extent,
                root,
                root_digest,
                record,
                trial_active,
                journal_rebuild,
                stage,
            });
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
    // next (never past `Recovery`, never below the record's own version outside
    // a trial), then fall back to RO if none is usable.
    if let Some(current) = record
        && let Some(fallback) = RwSlot::from_slot(current.fallback_slot)
        && layout.is_ab()
        && fallback != slot
        && let Some(fb_extent) = layout.extent(fallback.as_slot())
    {
        let fallback_floor = if trial_active {
            minimum
        } else {
            minimum.max(current.sec_version)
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
                return boot_ro(label, RecoveryReason::JournalWriteError, record, minimum);
            }
            fstart_log::warn!(
                "{}: fell back to journal slot {} fw={} sec={}",
                label,
                fallback.name(),
                fb_root.root().fw_version,
                fb_root.root().security_version,
            );
            return RoBoot::Rw(RwBoot {
                slot: fallback,
                extent: fb_extent,
                root: fb_root,
                root_digest: fb_digest,
                record: Some(fb_record),
                trial_active: false,
                journal_rebuild: None,
                stage,
            });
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
            minimum,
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
            return RoBoot::Rw(RwBoot {
                slot: fallback,
                extent: fb_extent,
                root: fb_root,
                root_digest: fb_digest,
                record: None,
                trial_active: false,
                journal_rebuild: journal_rebuild.map(|_| Slot::Recovery),
                stage,
            });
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
    boot_ro(label, RecoveryReason::NoValidRwSlot, record, minimum)
}

#[cfg(test)]
#[path = "ro_tests.rs"]
mod tests;
