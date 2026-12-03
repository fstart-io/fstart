// SPDX-License-Identifier: MIT OR Apache-2.0
//! RO pre-RAM slot selector and authenticated slot handoff.
//!
//! Stream-scans the two 4 KiB `SLOT_STATE` sectors (128 bytes of stack, safe
//! for CAR), validates [`SlotLayout`], enforces the effective rollback floor,
//! debits trial attempts via append-only NOR writes (never erasing in RO),
//! authenticates the chosen RW slot's `Root` at slot offset 0, and produces an
//! [`ActiveSlotHandoff`] for downstream stages and CrabEFI.
//!
//! [`ro`] runs the whole RO flow (TPM floor, selection, stage loading and
//! load-failure fallback) that platforms wrap with their flash transport,
//! console and hardware locks.

use fstart_core::ffs::trust::{TRUST_SIZE, TrustBlock};
use fstart_core::services::{BootMedia, FlashRegion};
use fstart_ffs::root::{AuthenticatedRoot, RootPolicy};
use fstart_ffs::slot_state::{
    AppendPlan, JournalScan, Phase, ScanStatus, Slot, SlotExtent, SlotLayout, SlotStateRecord,
    TrialConfirm, plan_ro_append, program_record_verified, scan_journal_flash,
};
use zerocopy::byteorder::{LE, U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

use crate::root::{SliceBootMedia, read_boot_root_with_digest};

#[cfg(feature = "ab-ro")]
pub mod ro;
pub mod rw;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryReason {
    InvalidLayout,
    JournalConflict,
    JournalCorrupt,
    JournalReadError,
    NoValidRwSlot,
    RequestedRecovery,
    TpmPolicyFailure,
}

impl RecoveryReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidLayout => "invalid_layout",
            Self::JournalConflict => "journal_conflict",
            Self::JournalCorrupt => "journal_corrupt",
            Self::JournalReadError => "journal_read_error",
            Self::NoValidRwSlot => "no_valid_rw_slot",
            Self::RequestedRecovery => "requested_recovery",
            Self::TpmPolicyFailure => "tpm_policy_failure",
        }
    }
}

#[derive(Debug, Clone, Copy)]
#[allow(clippy::large_enum_variant)] // no_std: returned once per boot, no heap to Box
pub enum SlotDecision {
    BootRw {
        slot: Slot,
        extent: SlotExtent,
        root: AuthenticatedRoot,
        root_digest: [u8; 32],
        record: Option<SlotStateRecord>,
        trial_active: bool,
        sync_pending: bool,
        /// The journal was unusable; RW starts a new one with this fallback
        /// slot ([`TrialConfirm::journal_rebuild`]).
        journal_rebuild: Option<Slot>,
    },
    BootRecovery(RecoveryReason),
}

/// Board policy for RO slot selection.
#[derive(Debug, Clone, Copy)]
pub struct SelectorPolicy {
    /// On a provisioned board, a completely blank journal is lost state, not
    /// factory bring-up: it is handled like a corrupt journal.
    pub provisioned: bool,
}

/// Wire-safe handoff record carried from RO -> RW stages -> CrabEFI.
pub const HANDOFF_MAGIC: [u8; 4] = *b"FSSH";
pub const HANDOFF_VERSION: u8 = 2;

/// [`ActiveSlotHandoff::journal_rebuild`]: no rebuild.
pub const JOURNAL_REBUILD_NONE: u8 = 0;
/// [`ActiveSlotHandoff::journal_rebuild`]: rebuild with RO recovery as fallback.
pub const JOURNAL_REBUILD_NO_FALLBACK: u8 = 1;
/// [`ActiveSlotHandoff::journal_rebuild`]: rebuild with the peer slot, which
/// holds the same authenticated `Root`, as fallback.
pub const JOURNAL_REBUILD_PEER_FALLBACK: u8 = 2;

/// Opaque platform-private tail capacity inside [`ActiveSlotHandoff`].
pub const PLATFORM_TAIL_SIZE: usize = 64;

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned,
)]
#[repr(C)]
pub struct ActiveSlotHandoff {
    pub magic: [u8; 4],
    pub version: u8,
    pub active_slot: u8,
    pub slot_count: u8,
    pub trial_active: u8,
    pub sync_pending: u8,
    /// `JOURNAL_REBUILD_*`: RO found no usable journal and RW must start a
    /// new one. Zero (a reserved byte before) in older RO images.
    pub journal_rebuild: u8,
    /// `1` if RO probed a TPM 2.0 and locked its rollback floor NV index.
    pub tpm_present: u8,
    pub reserved: [u8; 1],
    pub state_sector_0: U32<LE>,
    pub state_sector_1: U32<LE>,
    pub slot_a_offset: U32<LE>,
    pub slot_a_size: U32<LE>,
    pub slot_b_offset: U32<LE>,
    pub slot_b_size: U32<LE>,
    pub fw_version: U32<LE>,
    pub last_attempt_ver: U32<LE>,
    pub last_attempt_status: U32<LE>,
    pub effective_floor: U64<LE>,
    pub sec_version: U64<LE>,
    /// Monotonic TPM 2.0 rollback floor read/advanced by RO (0 if no TPM).
    pub tpm_floor: U64<LE>,
    /// Elapsed microseconds RO spent verifying and loading RW (0 if unmeasured).
    pub ro_verify_us: U64<LE>,
    pub root_digest: [u8; 32],
    /// Copy of RO's build-patched [`TrustBlock`].
    pub trust_bytes: [u8; TRUST_SIZE],
    /// Opaque platform-specific tail (e.g. AMD ROM window / AP route / BIST).
    pub platform_tail: [u8; PLATFORM_TAIL_SIZE],
}

const _: () = assert!(core::mem::size_of::<ActiveSlotHandoff>() <= 4096);

impl ActiveSlotHandoff {
    #[allow(clippy::too_many_arguments)]
    pub fn from_decision(
        layout: SlotLayout,
        effective_floor: u64,
        slot: Slot,
        root: &AuthenticatedRoot,
        root_digest: [u8; 32],
        record: Option<SlotStateRecord>,
        trial_active: bool,
        sync_pending: bool,
        journal_rebuild: Option<Slot>,
        tpm_present: bool,
        tpm_floor: u64,
        ro_verify_us: u64,
        trust_bytes: [u8; TRUST_SIZE],
    ) -> Self {
        let (s0, s1) = layout.state_sectors();
        let (slot_a, slot_b, slot_count) = match layout {
            SlotLayout::RoA { slot_a, .. } => (slot_a, SlotExtent { offset: 0, size: 0 }, 1),
            SlotLayout::RoAB { slot_a, slot_b, .. } => (slot_a, slot_b, 2),
        };
        let (last_ver, last_status) = match record {
            Some(r) => (r.last_attempt_ver, r.last_attempt_status),
            None => (root.root().fw_version, 0),
        };
        let journal_rebuild = match journal_rebuild {
            None => JOURNAL_REBUILD_NONE,
            Some(Slot::Recovery) => JOURNAL_REBUILD_NO_FALLBACK,
            Some(_) => JOURNAL_REBUILD_PEER_FALLBACK,
        };
        Self {
            magic: HANDOFF_MAGIC,
            version: HANDOFF_VERSION,
            active_slot: slot as u8,
            slot_count,
            trial_active: u8::from(trial_active),
            sync_pending: u8::from(sync_pending),
            journal_rebuild,
            tpm_present: u8::from(tpm_present),
            reserved: [0; 1],
            state_sector_0: U32::new(s0),
            state_sector_1: U32::new(s1),
            slot_a_offset: U32::new(slot_a.offset),
            slot_a_size: U32::new(slot_a.size),
            slot_b_offset: U32::new(slot_b.offset),
            slot_b_size: U32::new(slot_b.size),
            fw_version: U32::new(root.root().fw_version),
            last_attempt_ver: U32::new(last_ver),
            last_attempt_status: U32::new(last_status),
            effective_floor: U64::new(effective_floor),
            sec_version: U64::new(root.root().security_version),
            tpm_floor: U64::new(tpm_floor),
            ro_verify_us: U64::new(ro_verify_us),
            root_digest,
            trust_bytes,
            platform_tail: [0; PLATFORM_TAIL_SIZE],
        }
    }

    /// Encode a platform-private tail record into [`Self::platform_tail`].
    ///
    /// Returns `false` if `T` is larger than [`PLATFORM_TAIL_SIZE`].
    pub fn set_tail<T: IntoBytes + Immutable>(&mut self, tail: &T) -> bool {
        let bytes = tail.as_bytes();
        if bytes.len() > PLATFORM_TAIL_SIZE {
            return false;
        }
        self.platform_tail.fill(0);
        self.platform_tail[..bytes.len()].copy_from_slice(bytes);
        true
    }

    /// Decode a platform-private tail record from [`Self::platform_tail`].
    pub fn tail<T: FromBytes>(&self) -> Option<T> {
        let len = core::mem::size_of::<T>();
        if len > PLATFORM_TAIL_SIZE {
            return None;
        }
        T::read_from_bytes(&self.platform_tail[..len]).ok()
    }

    /// Parse RO's build-patched [`TrustBlock`] carried in this handoff.
    pub fn trust_block(&self) -> Option<TrustBlock> {
        TrustBlock::parse(&self.trust_bytes).filter(|t| t.key_count.get() > 0)
    }

    /// Write this handoff record to a reserved DRAM address before jumping to RW.
    ///
    /// # Safety
    /// `addr` must point to at least `size_of::<ActiveSlotHandoff>()` bytes of
    /// writable, reserved DRAM that is disjoint from `self` and persists across
    /// the RO -> RW jump.
    pub unsafe fn write_to_addr(&self, addr: u64) {
        let bytes = self.as_bytes();
        // SAFETY: caller guarantees `addr` is writable reserved DRAM.
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, bytes.len());
        }
    }

    /// Read and validate an [`ActiveSlotHandoff`] from a reserved DRAM address.
    ///
    /// # Safety
    /// `addr` must point to at least `size_of::<ActiveSlotHandoff>()` bytes of
    /// readable DRAM written by RO.
    pub unsafe fn read_from_addr(addr: u64) -> Option<Self> {
        let mut bytes = [0u8; core::mem::size_of::<Self>()];
        // SAFETY: caller guarantees `addr` is readable DRAM.
        unsafe {
            core::ptr::copy_nonoverlapping(addr as *const u8, bytes.as_mut_ptr(), bytes.len());
        }
        let handoff = Self::read_from_bytes(&bytes).ok()?;
        if handoff.magic != HANDOFF_MAGIC || handoff.version != HANDOFF_VERSION {
            return None;
        }
        Some(handoff)
    }

    pub fn layout(&self) -> Option<SlotLayout> {
        if self.magic != HANDOFF_MAGIC || self.version != HANDOFF_VERSION {
            return None;
        }
        let slot_a = SlotExtent {
            offset: self.slot_a_offset.get(),
            size: self.slot_a_size.get(),
        };
        match self.slot_count {
            1 => Some(SlotLayout::RoA {
                state_sector_0: self.state_sector_0.get(),
                state_sector_1: self.state_sector_1.get(),
                slot_a,
            }),
            2 => Some(SlotLayout::RoAB {
                state_sector_0: self.state_sector_0.get(),
                state_sector_1: self.state_sector_1.get(),
                slot_a,
                slot_b: SlotExtent {
                    offset: self.slot_b_offset.get(),
                    size: self.slot_b_size.get(),
                },
            }),
            _ => None,
        }
    }

    pub fn slot(&self) -> Option<Slot> {
        Slot::from_u8(self.active_slot)
    }

    /// `Some(fallback)` when RO asked RW to rebuild the journal, `Some(None)`
    /// otherwise; `None` for an encoding this RW does not know.
    pub fn journal_rebuild(&self) -> Option<Option<Slot>> {
        match self.journal_rebuild {
            JOURNAL_REBUILD_NONE => Some(None),
            JOURNAL_REBUILD_NO_FALLBACK => Some(Some(Slot::Recovery)),
            JOURNAL_REBUILD_PEER_FALLBACK => self.slot().and_then(Slot::other_rw).map(Some),
            _ => None,
        }
    }

    /// The RW journal context ([`TrialConfirm`]) for the running slot, using
    /// the TPM state RO recorded in this handoff.
    pub fn trial_confirm(&self) -> Option<TrialConfirm> {
        Some(TrialConfirm {
            layout: self.layout()?,
            running_slot: self.slot()?,
            running_fw_version: self.fw_version.get(),
            running_sec_version: self.sec_version.get(),
            running_root_digest: self.root_digest,
            effective_floor: self.effective_floor.get(),
            has_tpm_floor: self.tpm_present != 0,
            tpm_floor: self.tpm_floor.get(),
            trial_active: self.trial_active != 0,
            sync_pending: self.sync_pending != 0,
            journal_rebuild: self.journal_rebuild()?,
        })
    }
}

fn verify_slot(
    media: &(impl BootMedia + ?Sized),
    extent: SlotExtent,
    base_policy: &RootPolicy<'_>,
) -> Option<(AuthenticatedRoot, [u8; 32])> {
    let slice = SliceBootMedia::new(media, extent.offset as usize, extent.size as usize)?;
    let policy = RootPolicy {
        image_family: base_policy.image_family,
        minimum_security_version: base_policy.minimum_security_version,
        image_size: extent.size as u64,
        max_directory_size: base_policy.max_directory_size,
        keys: base_policy.keys,
    };
    read_boot_root_with_digest(&slice, 0, &policy).ok()
}

fn try_fallback(
    layout: SlotLayout,
    preferred: Slot,
    media: &(impl BootMedia + ?Sized),
    policy: &RootPolicy<'_>,
    record: Option<SlotStateRecord>,
) -> SlotDecision {
    if let Some(extent) = layout.extent(preferred)
        && let Some((root, root_digest)) = verify_slot(media, extent, policy)
    {
        return SlotDecision::BootRw {
            slot: preferred,
            extent,
            root,
            root_digest,
            record,
            trial_active: false,
            sync_pending: false,
            journal_rebuild: None,
        };
    }
    SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot)
}

/// Append `rec` from RO (never erasing) at the next erased cell of the
/// active sector and account for it in `scan`. Returns whether it committed.
pub fn append_ro(
    flash: &mut (impl FlashRegion + ?Sized),
    layout: SlotLayout,
    scan: &mut JournalScan,
    rec: &SlotStateRecord,
) -> bool {
    let Some(plan) = plan_ro_append(scan) else {
        return false;
    };
    let AppendPlan::WriteInSector { sector, offset } = plan else {
        return false;
    };
    let (s0_off, s1_off) = layout.state_sectors();
    let base = if sector == 0 { s0_off } else { s1_off };
    let committed = base
        .checked_add(offset as u32)
        .is_some_and(|abs| program_record_verified(flash, abs, rec).is_ok());
    scan.note_append(plan, committed.then_some(*rec));
    committed
}

/// Boot without a usable journal (blank on a provisioned board, corrupt, or
/// conflicting), asking RW to rebuild it.
///
/// Choosing between two different images blindly could restart an exhausted
/// trial or roll back to an image the journal had retired, so RO only boots
/// when the choice is unambiguous: both slots verify with the same `Root`
/// (the peer becomes the rebuilt journal's fallback), or exactly one slot
/// verifies (no RW fallback). Two different verifying images stay `reason`.
fn select_without_journal(
    layout: SlotLayout,
    media: &(impl BootMedia + ?Sized),
    policy: &RootPolicy<'_>,
    reason: RecoveryReason,
) -> SlotDecision {
    let verified = |slot| {
        let extent = layout.extent(slot)?;
        verify_slot(media, extent, policy).map(|(root, digest)| (slot, extent, root, digest))
    };
    let boot =
        |(slot, extent, root, root_digest): (Slot, SlotExtent, AuthenticatedRoot, [u8; 32]),
         fallback: Slot| SlotDecision::BootRw {
            slot,
            extent,
            root,
            root_digest,
            record: None,
            trial_active: false,
            sync_pending: false,
            journal_rebuild: Some(fallback),
        };
    match (verified(Slot::A), verified(Slot::B)) {
        (Some(a), Some(b)) if a.3 == b.3 => boot(a, Slot::B),
        (Some(_), Some(_)) => SlotDecision::BootRecovery(reason),
        (Some(only), None) | (None, Some(only)) => boot(only, Slot::Recovery),
        (None, None) => SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot),
    }
}

/// Select and authenticate the active RW slot from RO, scanning the journal.
///
/// `policy.minimum_security_version` must already incorporate
/// `max(trust.minimum_security_version(), tpm_nv_floor)`.
pub fn select_slot(
    layout: SlotLayout,
    selector_policy: SelectorPolicy,
    flash: &mut (impl FlashRegion + ?Sized),
    media: &(impl BootMedia + ?Sized),
    policy: &RootPolicy<'_>,
) -> SlotDecision {
    let (s0_off, s1_off) = layout.state_sectors();
    let Ok(mut scan) = scan_journal_flash(flash, s0_off, s1_off) else {
        return SlotDecision::BootRecovery(RecoveryReason::JournalReadError);
    };
    select_slot_scanned(layout, selector_policy, flash, media, policy, &mut scan)
}

/// [`select_slot`] over the boot's one authoritative journal `scan`, which
/// RO's appends keep current ([`JournalScan::note_append`]).
pub fn select_slot_scanned(
    layout: SlotLayout,
    selector_policy: SelectorPolicy,
    flash: &mut (impl FlashRegion + ?Sized),
    media: &(impl BootMedia + ?Sized),
    policy: &RootPolicy<'_>,
    scan: &mut JournalScan,
) -> SlotDecision {
    let Ok(capacity) = u32::try_from(media.size()) else {
        return SlotDecision::BootRecovery(RecoveryReason::InvalidLayout);
    };
    if layout.validate(capacity).is_err() {
        return SlotDecision::BootRecovery(RecoveryReason::InvalidLayout);
    }

    match scan.status {
        ScanStatus::Conflict => {
            select_without_journal(layout, media, policy, RecoveryReason::JournalConflict)
        }
        ScanStatus::Corrupt => {
            select_without_journal(layout, media, policy, RecoveryReason::JournalCorrupt)
        }
        ScanStatus::Blank if selector_policy.provisioned => {
            select_without_journal(layout, media, policy, RecoveryReason::JournalCorrupt)
        }
        ScanStatus::Blank => {
            // Factory bring-up with blank journal: try Slot A, then Slot B, then recovery.
            for slot in [Slot::A, Slot::B] {
                if let Some(extent) = layout.extent(slot)
                    && let Some((root, root_digest)) = verify_slot(media, extent, policy)
                {
                    return SlotDecision::BootRw {
                        slot,
                        extent,
                        root,
                        root_digest,
                        record: None,
                        trial_active: false,
                        sync_pending: false,
                        journal_rebuild: None,
                    };
                }
            }
            SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot)
        }
        ScanStatus::Valid { record, .. } => match record.phase {
            Phase::Recovery => SlotDecision::BootRecovery(RecoveryReason::RequestedRecovery),
            Phase::Installing => {
                // Interrupted install: fall back to the untouched slot (or recovery in RO/A).
                try_fallback(layout, record.fallback_slot, media, policy, Some(record))
            }
            Phase::Stable | Phase::FloorPending | Phase::Syncing => {
                if let Some(extent) = layout.extent(record.active_slot)
                    && let Some((root, root_digest)) = verify_slot(media, extent, policy)
                    && record.matches_root_digest(&root_digest)
                {
                    return SlotDecision::BootRw {
                        slot: record.active_slot,
                        extent,
                        root,
                        root_digest,
                        record: Some(record),
                        trial_active: false,
                        sync_pending: record.phase == Phase::Syncing,
                        journal_rebuild: None,
                    };
                }
                if record.phase == Phase::FloorPending {
                    return floor_pending_fallback(layout, flash, media, policy, scan, record);
                }
                if record.phase == Phase::Stable {
                    return stable_fallback(layout, flash, media, policy, scan, record);
                }
                try_fallback(layout, record.fallback_slot, media, policy, Some(record))
            }
            Phase::Trial => select_trial(layout, flash, media, policy, scan, record),
        },
    }
}

/// `Stable` whose active slot failed Root authentication: never roll back below
/// `record.sec_version`, and persist `next_load_fallback` so the broken slot is
/// not retried on every boot.
fn stable_fallback(
    layout: SlotLayout,
    flash: &mut (impl FlashRegion + ?Sized),
    media: &(impl BootMedia + ?Sized),
    policy: &RootPolicy<'_>,
    scan: &mut JournalScan,
    record: SlotStateRecord,
) -> SlotDecision {
    let fallback = record.fallback_slot;
    let Some(extent) = layout.extent(fallback) else {
        return SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot);
    };
    let fallback_policy = RootPolicy {
        image_family: policy.image_family,
        minimum_security_version: policy.minimum_security_version.max(record.sec_version),
        image_size: policy.image_size,
        max_directory_size: policy.max_directory_size,
        keys: policy.keys,
    };
    let Some((root, root_digest)) = verify_slot(media, extent, &fallback_policy) else {
        return SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot);
    };
    let Some(switched) = record.next_load_fallback(
        root.root().fw_version,
        root.root().security_version,
        &root_digest,
    ) else {
        return SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot);
    };
    if !append_ro(flash, layout, scan, &switched) {
        return SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot);
    }
    SlotDecision::BootRw {
        slot: fallback,
        extent,
        root,
        root_digest,
        record: Some(switched),
        trial_active: false,
        sync_pending: false,
        journal_rebuild: None,
    }
}

/// `FloorPending` whose active slot failed authentication: the synced peer
/// holds the same image, so boot it and record `Syncing` from it
/// ([`SlotStateRecord::next_load_fallback`]) to keep the floor advance
/// pending while RW restores the broken slot.
fn floor_pending_fallback(
    layout: SlotLayout,
    flash: &mut (impl FlashRegion + ?Sized),
    media: &(impl BootMedia + ?Sized),
    policy: &RootPolicy<'_>,
    scan: &mut JournalScan,
    record: SlotStateRecord,
) -> SlotDecision {
    let fallback = record.fallback_slot;
    let Some(extent) = layout.extent(fallback) else {
        return SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot);
    };
    let Some((root, root_digest)) = verify_slot(media, extent, policy) else {
        return SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot);
    };
    let Some(syncing) = record.next_load_fallback(
        root.root().fw_version,
        root.root().security_version,
        &root_digest,
    ) else {
        // A different image in the fallback slot: booting it would drop the
        // pending floor advance.
        return SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot);
    };
    let committed = append_ro(flash, layout, scan, &syncing);
    SlotDecision::BootRw {
        slot: fallback,
        extent,
        root,
        root_digest,
        record: Some(if committed { syncing } else { record }),
        trial_active: false,
        sync_pending: committed,
        journal_rebuild: None,
    }
}

fn select_trial(
    layout: SlotLayout,
    flash: &mut (impl FlashRegion + ?Sized),
    media: &(impl BootMedia + ?Sized),
    policy: &RootPolicy<'_>,
    scan: &mut JournalScan,
    record: SlotStateRecord,
) -> SlotDecision {
    let verified = if record.tries_left > 0 {
        layout
            .extent(record.active_slot)
            .and_then(|extent| verify_slot(media, extent, policy).map(|(r, d)| (extent, r, d)))
            .filter(|(_, _, digest)| record.matches_root_digest(digest))
    } else {
        None
    };

    let Some((extent, root, root_digest)) = verified else {
        // Trial exhausted OR candidate failed verification: verify
        // the fallback slot first so the persisted Stable record
        // binds the fallback slot's actual Root digest and versions
        // (otherwise the *next* cold boot would reject it).
        if let Some(fb_extent) = layout.extent(record.fallback_slot)
            && let Some((fb_root, fb_digest)) = verify_slot(media, fb_extent, policy)
        {
            let persisted = record
                .next_trial_exhausted(
                    fb_root.root().fw_version,
                    fb_root.root().security_version,
                    &fb_digest,
                )
                .filter(|next| append_ro(flash, layout, scan, next))
                .unwrap_or(record);
            return SlotDecision::BootRw {
                slot: record.fallback_slot,
                extent: fb_extent,
                root: fb_root,
                root_digest: fb_digest,
                record: Some(persisted),
                trial_active: false,
                sync_pending: false,
                journal_rebuild: None,
            };
        }
        if let Some(next) = record.next_trial_exhausted_to_recovery() {
            let _ = append_ro(flash, layout, scan, &next);
        }
        return SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot);
    };

    // Commit the trial debit BEFORE jumping to RW. If the debit
    // cannot be persisted, do NOT jump to the untrusted trial slot.
    let Some(debited) = record.next_try_debit() else {
        return try_fallback(layout, record.fallback_slot, media, policy, Some(record));
    };
    if !append_ro(flash, layout, scan, &debited) {
        return try_fallback(layout, record.fallback_slot, media, policy, Some(record));
    }

    SlotDecision::BootRw {
        slot: record.active_slot,
        extent,
        root,
        root_digest,
        record: Some(debited),
        trial_active: true,
        sync_pending: false,
        journal_rebuild: None,
    }
}

#[cfg(all(test, feature = "ffs-signature"))]
mod tests;
