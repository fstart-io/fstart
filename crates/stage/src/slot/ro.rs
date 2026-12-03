// SPDX-License-Identifier: MIT OR Apache-2.0
//! The RO stage of RO/A/B firmware updates, shared by every platform.
//!
//! A platform brings up its console, opens the `SLOT_STATE` flash and a
//! memory-mapped view of the slots, probes its TPM, and calls [`run`]. It
//! gets back the authenticated RW stage, already loaded, with the
//! [`ActiveSlotHandoff`] for RW; or a [`Halt`] it must honour. Flash
//! transport, console, caching and hardware locks stay in the platform.
//!
//! Every step fails closed:
//! 1. One authoritative scan of the journal serves every decision of the
//!    boot; RO's own appends update it ([`JournalScan::note_append`]).
//! 2. With a TPM: `TPM2_Startup` and self test, read the rollback floor (or
//!    define it on the factory boot from an authentic slot A), advance it
//!    for `FloorPending` once both slots hold the confirmed image, record
//!    the enrollment in the journal, and write-lock the NV index.
//! 3. Without a TPM: halt when the board requires one, when the journal has
//!    floor work pending (`FloorPending`, `Syncing`), or when the journal
//!    records an enrolled TPM.
//! 4. Select and authenticate the slot ([`select_slot_scanned`]).
//! 5. Load its mainstage into the platform's window. If that fails, boot
//!    the journal's fallback slot and persist the fallback
//!    ([`SlotStateRecord::next_load_fallback`]).

use fstart_core::ffs::trust::{TRUST_SIZE, TrustBlock};
use fstart_core::services::{BootMedia, FlashRegion};
use fstart_crypto::digest::Sha256Hasher;
use fstart_driver_tpm::Transport;
use fstart_driver_tpm::tpm20::{self, FloorAdvance, StartupType};
use fstart_ffs::root::{AuthenticatedRoot, BootstrapDescriptor, BootstrapRole, RootPolicy};
pub use fstart_ffs::slot_state::TpmFloorPolicy;
use fstart_ffs::slot_state::{
    JournalScan, Phase, ScanStatus, Slot, SlotExtent, SlotLayout, SlotStateRecord,
    scan_journal_flash,
};

use super::{ActiveSlotHandoff, SelectorPolicy, SlotDecision, append_ro, select_slot_scanned};
use crate::boot::{LoadError, MemoryPolicy, MemoryWindow};
use crate::root::{MAX_DIRECTORY_SIZE, SliceBootMedia, read_boot_root_with_digest};

/// Board policy for the RO stage, as plain values.
#[derive(Debug, Clone, Copy)]
pub struct RoPolicy {
    /// Flash bytes the slot layout must fit in (RO excluded).
    pub flash_capacity: u32,
    /// A blank journal is lost state, not factory bring-up
    /// ([`SelectorPolicy::provisioned`]).
    pub provisioned: bool,
    /// TPM 2.0 rollback-floor enforcement and enrollment policy.
    pub tpm: TpmFloorPolicy,
    /// TPM 2.0 NV index of the rollback floor.
    pub rollback_nv_index: u32,
    /// Bootstrap descriptor role RO authenticates and loads (`Mainstage` on
    /// QEMU/AMD, `Romstage` on Intel XIP).
    pub stage_role: BootstrapRole,
    /// Where RW's selected stage loads/executes; a `Root` placing it elsewhere is refused.
    pub stage_window: MemoryWindow,
}

/// RO's decision: the slot to run, its stage loaded, and what RW must know.
#[derive(Debug, Clone, Copy)]
pub struct RoBoot<E> {
    pub slot: Slot,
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

impl<E> RoBoot<E> {
    pub fn handoff(
        &self,
        layout: SlotLayout,
        trust_bytes: [u8; TRUST_SIZE],
        ro_verify_us: u64,
    ) -> ActiveSlotHandoff {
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
            self.tpm_present,
            self.tpm_floor,
            ro_verify_us,
            trust_bytes,
        )
    }
}

/// RO must not boot RW; the reason was logged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Halt(pub &'static str);

/// The stage loader a platform passes to [`run`]: it gets the slot as
/// slot-relative media, the authenticated mainstage descriptor and the
/// memory policy covering [`RoPolicy::stage_window`].
pub type LoadStage<'l, M, E> = dyn FnMut(&SliceBootMedia<'_, M>, &BootstrapDescriptor, &MemoryPolicy<'_>) -> Result<E, LoadError>
    + 'l;

fn tpm_halt(label: &str, what: &'static str, err: fstart_driver_tpm::Error) -> Halt {
    let (kind, code) = match err {
        fstart_driver_tpm::Error::Timeout => ("timeout", 0),
        fstart_driver_tpm::Error::Locality => ("locality", 0),
        fstart_driver_tpm::Error::Protocol => ("protocol", 0),
        fstart_driver_tpm::Error::Response => ("response", 0),
        fstart_driver_tpm::Error::Code(code) => ("code", code),
    };
    fstart_log::error!("{}: {}: {} ({:#x})", label, what, kind, code);
    Halt(what)
}

fn halt(label: &str, what: &'static str) -> Halt {
    fstart_log::error!("{}: {}", label, what);
    Halt(what)
}

/// The slot's bootstrap descriptor for `role`, if it fits inside `window`.
fn stage_descriptor(
    root: &AuthenticatedRoot,
    role: BootstrapRole,
    window: MemoryWindow,
) -> Option<BootstrapDescriptor> {
    root.root()
        .descriptors
        .iter()
        .flatten()
        .find(|d| d.role == role)
        .copied()
        .filter(|d| d.load_addr == window.start && d.loaded_size <= window.size)
}

/// Stream-hash `[descriptor.offset, +descriptor.stored_size)` from `media` and
/// verify it matches `descriptor.stored_digest` (and `loaded_digest` when
/// uncompressed). Used both by fallback bootability checks and XIP loaders
/// that execute stages in-place without copying them through `load_stage`.
pub fn verify_stage_digest<M: BootMedia + ?Sized>(
    media: &M,
    descriptor: &BootstrapDescriptor,
) -> Result<(), LoadError> {
    let end = descriptor
        .offset
        .checked_add(descriptor.stored_size)
        .ok_or(LoadError::Bounds)?;
    if end > media.size() as u64 || descriptor.entry_offset >= descriptor.loaded_size {
        return Err(LoadError::Bounds);
    }
    if descriptor.compression == fstart_core::Compression::None
        && descriptor.loaded_digest != descriptor.stored_digest
    {
        return Err(LoadError::LoadedDigest);
    }
    let pos = usize::try_from(descriptor.offset).map_err(|_| LoadError::Bounds)?;
    let len = usize::try_from(descriptor.stored_size).map_err(|_| LoadError::Bounds)?;
    let digest = if let Some(mapped) = media.map(pos, len) {
        let mut hasher = Sha256Hasher::new();
        hasher.update(mapped);
        hasher.finalize()
    } else {
        let mut hasher = Sha256Hasher::new();
        let mut buf = [0u8; 4096];
        let mut cur = pos;
        let mut remaining = len;
        while remaining > 0 {
            let chunk = remaining.min(buf.len());
            if media
                .read_at(cur, &mut buf[..chunk])
                .map_err(|_| LoadError::Io)?
                != chunk
            {
                return Err(LoadError::Io);
            }
            hasher.update(&buf[..chunk]);
            cur += chunk;
            remaining -= chunk;
        }
        hasher.finalize()
    };
    if digest != descriptor.stored_digest {
        return Err(LoadError::StoredDigest);
    }
    Ok(())
}

/// Authenticate a slot's `Root` (at least `min_sec_version`, and
/// `expected_digest` when given), check its `role` bootstrap descriptor against
/// `window`, and stream-hash the stored stage against its digest.
fn verify_slot_bootable<M: BootMedia + ?Sized>(
    media: &M,
    extent: SlotExtent,
    base_policy: &RootPolicy<'_>,
    min_sec_version: u64,
    expected_digest: Option<&[u8; 32]>,
    role: BootstrapRole,
    window: MemoryWindow,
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
    let descriptor = stage_descriptor(&root, role, window)?;
    verify_stage_digest(&slice, &descriptor).ok()?;
    Some((root, digest, descriptor))
}

fn load_slot<M: BootMedia + ?Sized, E>(
    media: &M,
    extent: SlotExtent,
    descriptor: &BootstrapDescriptor,
    window: MemoryWindow,
    load: &mut LoadStage<'_, M, E>,
) -> Result<E, LoadError> {
    let slice = SliceBootMedia::new(media, extent.offset as usize, extent.size as usize)
        .ok_or(LoadError::Bounds)?;
    let writable = [window];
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
#[allow(clippy::too_many_arguments)]
fn read_or_provision_floor<M: BootMedia + ?Sized, T: Transport + ?Sized>(
    label: &str,
    tpm: &mut T,
    policy: &RoPolicy,
    trust: &TrustBlock,
    layout: SlotLayout,
    media: &M,
    scan: &JournalScan,
) -> Result<u64, Halt> {
    let code = match tpm20::read_rollback_floor(tpm, policy.rollback_nv_index) {
        Ok(floor) => {
            fstart_log::info!("{}: TPM rollback floor = {}", label, floor);
            return Ok(floor);
        }
        Err(fstart_driver_tpm::Error::Code(code))
            if tpm20::rc::base(code) == tpm20::rc::HANDLE
                || code == tpm20::rc::NV_UNINITIALIZED =>
        {
            code
        }
        Err(e) => return Err(tpm_halt(label, "TPM rollback floor read failed", e)),
    };
    let can_provision = policy.tpm.provision()
        && match scan.status {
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
        return Err(halt(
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
        if let Some((root, _, _)) = verify_slot_bootable(
            media,
            extent,
            &base,
            min,
            None,
            policy.stage_role,
            policy.stage_window,
        ) {
            let sec = root.root().security_version.max(min);
            initial = Some(match initial {
                Some(cur) => cur.min(sec),
                None => sec,
            });
        }
    }
    let Some(initial) = initial else {
        return Err(halt(
            label,
            "cannot provision TPM floor without an authentic RW slot",
        ));
    };
    let provisioned = if code == tpm20::rc::NV_UNINITIALIZED {
        tpm20::resume_uninitialized_rollback_floor(tpm, policy.rollback_nv_index, initial)
    } else {
        tpm20::provision_rollback_floor(tpm, policy.rollback_nv_index, initial)
    };
    let floor = provisioned.map_err(|e| tpm_halt(label, "TPM rollback provisioning failed", e))?;
    fstart_log::info!("{}: provisioned TPM rollback floor = {}", label, floor);
    Ok(floor)
}

/// Advance the floor for a `FloorPending` record once every slot holds the
/// confirmed image, then append the finalizing `Stable`. Returns the floor.
#[allow(clippy::too_many_arguments)]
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
                    policy.stage_role,
                    policy.stage_window,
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
                    let _ = tpm_halt(label, "TPM rollback floor advance failed", e);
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

/// Run the RO stage: TPM floor, slot selection and stage loading.
///
/// `flash` addresses the `SLOT_STATE` sectors by absolute flash offset and
/// `media` maps the slots. `tpm` is the probed TPM 2.0 FIFO transport, if
/// one answered. `load` places the stage ([`LoadStage`]).
#[allow(clippy::too_many_arguments)]
pub fn run<F, M, T, E>(
    label: &str,
    layout: SlotLayout,
    trust: &TrustBlock,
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
    if layout.validate(policy.flash_capacity).is_err() {
        return Err(halt(label, "invalid A/B slot layout"));
    }
    let (s0, s1) = layout.state_sectors();
    let Ok(mut scan) = scan_journal_flash(flash, s0, s1) else {
        return Err(halt(label, "SLOT_STATE read failed"));
    };

    let mut tpm_floor = 0;
    let mut tpm_present = false;
    if policy.tpm.enabled()
        && let Some(tpm) = tpm
    {
        match tpm20::startup(tpm, StartupType::Clear) {
            Ok(()) | Err(fstart_driver_tpm::Error::Code(tpm20::rc::INITIALIZE)) => {}
            Err(e) => return Err(tpm_halt(label, "TPM2_Startup failed", e)),
        }
        tpm20::self_test(tpm, false).map_err(|e| tpm_halt(label, "TPM2_SelfTest failed", e))?;
        tpm_floor = read_or_provision_floor(label, tpm, policy, trust, layout, media, &scan)?;
        tpm_present = true;
        if let Some(record) = scan.record()
            && record.phase == Phase::FloorPending
        {
            tpm_floor = finalize_floor(
                label, tpm, policy, trust, layout, flash, media, &mut scan, record, tpm_floor,
            )?;
        }
        if let Some(enrolled) = scan.record().and_then(|r| r.next_tpm_enrolled()) {
            if append_ro(flash, layout, &mut scan, &enrolled) {
                fstart_log::info!("{}: TPM enrollment recorded in SLOT_STATE", label);
            } else {
                fstart_log::warn!("{}: could not record TPM enrollment", label);
            }
        }
        tpm20::lock_rollback_floor(tpm, policy.rollback_nv_index)
            .map_err(|e| tpm_halt(label, "failed to lock TPM rollback floor", e))?;
        fstart_log::info!("{}: TPM rollback floor locked", label);
    }

    if !tpm_present {
        if policy.tpm.required() {
            return Err(halt(label, "required FIFO TPM 2.0 absent"));
        }
        // Floor work pending, or a board that enrolled a TPM: a TPM that
        // stopped answering must not silently drop the floor to the RO
        // minimum. (The journal is not authenticated: this catches faults,
        // not a physical attacker rewriting SLOT_STATE.)
        if let Some(record) = scan.record() {
            if matches!(record.phase, Phase::FloorPending | Phase::Syncing) {
                fstart_log::error!(
                    "{}: SLOT_STATE has a floor advance pending (sec={}) but no TPM answered",
                    label,
                    record.sec_version,
                );
                return Err(Halt("TPM missing with a floor advance pending"));
            }
            if record.is_tpm_enrolled() {
                if policy.tpm.halt_on_removal() {
                    return Err(halt(label, "TPM enrolled in SLOT_STATE but none answered"));
                }
                fstart_log::warn!(
                    "{}: previously enrolled header TPM absent; falling back to RO minimum floor",
                    label,
                );
            }
        }
        if policy.tpm.enabled() {
            fstart_log::warn!(
                "{}: no FIFO TPM 2.0; hardware anti-rollback unavailable",
                label
            );
        } else {
            fstart_log::info!("{}: TPM rollback floor disabled by board policy", label);
        }
    }

    let effective_floor = trust.minimum_security_version.get().max(tpm_floor);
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
    let (slot, extent, root, root_digest, record, trial_active, sync_pending, journal_rebuild) =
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
                fstart_log::error!("{}: recovery required ({})", label, reason.as_str());
                return Err(Halt("recovery required"));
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

    let window = policy.stage_window;
    let primary = stage_descriptor(&root, policy.stage_role, window)
        .ok_or(LoadError::Bounds)
        .and_then(|descriptor| load_slot(media, extent, &descriptor, window, load));
    let primary_err = match primary {
        Ok(stage) => {
            return Ok(RoBoot {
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
    // Only fall back where the journal designates an RW fallback (never past
    // `Syncing` or `Recovery`, never below the record's own version outside
    // a trial).
    let Some(current) = record else {
        return Err(halt(label, "no journal record permitting RW fallback"));
    };
    let fallback = current.fallback_slot;
    let Some(fb_extent) = layout
        .extent(fallback)
        .filter(|_| layout.is_ab() && fallback != slot)
    else {
        return Err(halt(label, "no journal-permitted RW fallback slot"));
    };
    let fallback_floor = if trial_active {
        effective_floor
    } else {
        effective_floor.max(current.sec_version)
    };
    let Some((fb_root, fb_digest, fb_descriptor)) = verify_slot_bootable(
        media,
        fb_extent,
        &root_policy,
        fallback_floor,
        None,
        policy.stage_role,
        window,
    ) else {
        return Err(halt(label, "fallback slot failed authentication"));
    };
    let Some(fb_record) = current.next_load_fallback(
        fb_root.root().fw_version,
        fb_root.root().security_version,
        &fb_digest,
    ) else {
        return Err(halt(label, "journal does not permit this fallback"));
    };
    let Ok(stage) = load_slot(media, fb_extent, &fb_descriptor, window, load) else {
        return Err(halt(label, "fallback slot stage load failed"));
    };
    if !append_ro(flash, layout, &mut scan, &fb_record) {
        return Err(halt(label, "failed to persist fallback SLOT_STATE record"));
    }
    fstart_log::warn!(
        "{}: fell back to journal slot {} fw={} sec={}",
        label,
        fallback.name(),
        fb_root.root().fw_version,
        fb_root.root().security_version,
    );
    Ok(RoBoot {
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
    })
}

#[cfg(test)]
#[path = "ro_tests.rs"]
mod tests;
