// SPDX-License-Identifier: MIT OR Apache-2.0
//! RO pre-RAM slot selector and authenticated slot handoff.
//!
//! Stream-scans the two 4 KiB `SLOT_STATE` sectors (128 bytes of stack, safe
//! for CAR), validates [`SlotLayout`], enforces the effective rollback floor,
//! debits trial attempts via append-only NOR writes (never erasing in RO),
//! authenticates the chosen RW slot's `Root` at slot offset 0, and produces an
//! [`ActiveSlotHandoff`] for downstream stages and CrabEFI.
//!
//! [`ro`] runs the whole RO flow (TPM floor, selection, stage loading,
//! load-failure fallback and RO recovery fallback) that platforms wrap with
//! their flash transport, console and hardware locks.

use fstart_core::services::{BootMedia, FlashRegion};
use fstart_ffs::root::{AuthenticatedRoot, RootPolicy};
use fstart_ffs::slot_state::{
    AppendPlan, JournalScan, Phase, ScanStatus, SlotStateRecord, plan_ro_append,
    program_record_verified, scan_journal_flash,
};
pub use fstart_ffs::slot_state::{SECTOR_SIZE, Slot, SlotExtent, SlotLayout, TrialConfirm};
use zerocopy::byteorder::{LE, U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

use crate::root::{SliceBootMedia, read_boot_root_with_digest};

#[cfg(all(feature = "ffs-signature", target_arch = "x86_64", target_os = "none"))]
pub mod prolog;
#[cfg(feature = "ffs-signature")]
pub mod ro;

/// Authenticated RW slot selected by RO (never [`Slot::Recovery`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RwSlot {
    A,
    B,
}

impl RwSlot {
    pub const fn as_slot(self) -> Slot {
        match self {
            Self::A => Slot::A,
            Self::B => Slot::B,
        }
    }

    pub const fn from_slot(slot: Slot) -> Option<Self> {
        match slot {
            Slot::A => Some(Self::A),
            Slot::B => Some(Self::B),
            Slot::Recovery => None,
        }
    }

    pub const fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }

    pub const fn name(self) -> &'static str {
        self.as_slot().name()
    }
}

impl From<RwSlot> for Slot {
    fn from(slot: RwSlot) -> Self {
        slot.as_slot()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryReason {
    InvalidLayout,
    JournalConflict,
    JournalCorrupt,
    JournalReadError,
    JournalWriteError,
    NoValidRwSlot,
    RequestedRecovery,
}

impl RecoveryReason {
    const ALL: [Self; 7] = [
        Self::InvalidLayout,
        Self::JournalConflict,
        Self::JournalCorrupt,
        Self::JournalReadError,
        Self::JournalWriteError,
        Self::NoValidRwSlot,
        Self::RequestedRecovery,
    ];

    /// The byte of [`ActiveSlotHandoff::recovery_reason`]; 0 is no recovery.
    const fn wire(self) -> u8 {
        self as u8 + 1
    }

    fn from_wire(byte: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|reason| reason.wire() == byte)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidLayout => "invalid_layout",
            Self::JournalConflict => "journal_conflict",
            Self::JournalCorrupt => "journal_corrupt",
            Self::JournalReadError => "journal_read_error",
            Self::JournalWriteError => "journal_write_error",
            Self::NoValidRwSlot => "no_valid_rw_slot",
            Self::RequestedRecovery => "requested_recovery",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum SlotDecision<V = AuthenticatedRoot> {
    BootRw {
        slot: RwSlot,
        extent: SlotExtent,
        root: V,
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
    /// Why RO boots itself, for its later stages; 0 in a slot's handoff.
    pub recovery_reason: u8,
    /// 1: a TPM answered RO, which locked its rollback floor, `tpm_floor`.
    pub tpm_present: u8,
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
    pub tpm_floor: U64<LE>,
    pub root_digest: [u8; 32],
}

impl ActiveSlotHandoff {
    #[expect(
        clippy::too_many_arguments,
        reason = "one argument per slot decision input"
    )]
    pub fn from_decision(
        layout: SlotLayout,
        effective_floor: u64,
        slot: RwSlot,
        root: &AuthenticatedRoot,
        root_digest: [u8; 32],
        record: Option<SlotStateRecord>,
        trial_active: bool,
        sync_pending: bool,
        journal_rebuild: Option<Slot>,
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
            active_slot: slot.as_slot() as u8,
            slot_count,
            trial_active: u8::from(trial_active),
            sync_pending: u8::from(sync_pending),
            journal_rebuild,
            recovery_reason: 0,
            tpm_present: 0,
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
            tpm_floor: U64::new(0),
            root_digest,
        }
    }

    /// Build a handoff for continuing in RO itself as a recovery boot.
    ///
    /// Uses [`Slot::Recovery`] in `active_slot` with `trial_active = 0` and
    /// `sync_pending = 0` so downstream stages know this is a recovery boot
    /// and never confirm a trial or bump the TPM floor.
    pub fn from_recovery(
        layout: SlotLayout,
        reason: RecoveryReason,
        effective_floor: u64,
        ro_security_version: u64,
        record: Option<SlotStateRecord>,
    ) -> Self {
        let (s0, s1) = layout.state_sectors();
        let (slot_a, slot_b, slot_count) = match layout {
            SlotLayout::RoA { slot_a, .. } => (slot_a, SlotExtent { offset: 0, size: 0 }, 1),
            SlotLayout::RoAB { slot_a, slot_b, .. } => (slot_a, slot_b, 2),
        };
        let (last_ver, last_status) = match record {
            Some(r) => (r.last_attempt_ver, r.last_attempt_status),
            None => (0, 0),
        };
        Self {
            magic: HANDOFF_MAGIC,
            version: HANDOFF_VERSION,
            active_slot: Slot::Recovery as u8,
            slot_count,
            trial_active: 0,
            sync_pending: 0,
            journal_rebuild: JOURNAL_REBUILD_NONE,
            recovery_reason: reason.wire(),
            tpm_present: 0,
            state_sector_0: U32::new(s0),
            state_sector_1: U32::new(s1),
            slot_a_offset: U32::new(slot_a.offset),
            slot_a_size: U32::new(slot_a.size),
            slot_b_offset: U32::new(slot_b.offset),
            slot_b_size: U32::new(slot_b.size),
            fw_version: U32::new(0),
            last_attempt_ver: U32::new(last_ver),
            last_attempt_status: U32::new(last_status),
            effective_floor: U64::new(effective_floor),
            sec_version: U64::new(ro_security_version),
            tpm_floor: U64::new(0),
            root_digest: [0; 32],
        }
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

    /// Whether this handoff describes an RO recovery boot.
    pub fn is_recovery(&self) -> bool {
        self.slot() == Some(Slot::Recovery)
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

    /// With the rollback floor RO locked, if a TPM answered it.
    #[must_use]
    pub fn with_tpm(mut self, present: bool, floor: u64) -> Self {
        self.tpm_present = u8::from(present);
        self.tpm_floor = U64::new(floor);
        self
    }

    /// The RW journal context ([`TrialConfirm`]) for the running slot.
    fn trial_confirm(&self) -> Option<TrialConfirm> {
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

    /// Write the serialized handoff bytes to `addr` in reserved handoff RAM.
    ///
    /// # Safety
    /// `addr..addr + size_of::<ActiveSlotHandoff>()` must point to writable,
    /// mapped reserved RAM outside the target stage's image, BSS, and stack.
    pub unsafe fn write_to_addr(&self, addr: u64) {
        let dst = addr as *mut u8;
        for (i, &byte) in self.as_bytes().iter().enumerate() {
            // SAFETY: caller guarantees mapped writable reserved handoff memory.
            unsafe { fstart_core::mmio::write8(dst.add(i), byte) };
        }
    }

    /// Read and structurally parse a handoff record from `addr`.
    ///
    /// # Safety
    /// `addr..addr + size_of::<ActiveSlotHandoff>()` must point to readable,
    /// mapped memory containing a written handoff record.
    #[must_use]
    pub unsafe fn read_from_addr(addr: u64) -> Option<Self> {
        let mut bytes = [0u8; core::mem::size_of::<Self>()];
        let src = addr as *const u8;
        for (i, dst) in bytes.iter_mut().enumerate() {
            // SAFETY: caller guarantees mapped readable handoff memory.
            *dst = unsafe { fstart_core::mmio::read8(src.add(i)) };
        }
        Self::read_from_bytes(&bytes).ok()
    }
}

/// Which mode a boot is running in: plain (no slot layout), an authenticated
/// RW slot, or RO recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootMode {
    /// Plain (non-slot) image running from RO.
    Plain,
    /// Authenticated RW slot entered via handoff from RO.
    RwSlot {
        slot: RwSlot,
        handoff: ActiveSlotHandoff,
    },
    /// RO recovery boot continuing in RO after RW slot selection failed.
    RoRecovery {
        handoff: ActiveSlotHandoff,
        reason: RecoveryReason,
    },
}

/// The flash region a stage is running from and where its FFS sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootRegion {
    /// Physical flash range of this boot's FFS window.
    pub ffs: fstart_core::description::Range,
    /// Whether this boot is plain RO, an authenticated RW slot, or RO recovery.
    pub mode: BootMode,
}

impl BootRegion {
    /// Plain (non-slot) boot running from RO with `ffs`.
    #[must_use]
    pub const fn plain(ffs: fstart_core::description::Range) -> Self {
        Self {
            ffs,
            mode: BootMode::Plain,
        }
    }

    /// RO recovery boot continuing in RO with RO's `ffs`.
    #[must_use]
    pub const fn recovery(
        ffs: fstart_core::description::Range,
        handoff: ActiveSlotHandoff,
        reason: RecoveryReason,
    ) -> Self {
        Self {
            ffs,
            mode: BootMode::RoRecovery { handoff, reason },
        }
    }

    /// Validate an RW slot handoff received from RO against RO's authoritative
    /// `expected_layout`, `flash_base`, and `flash_capacity` (RO excluded).
    ///
    /// Rejects malformed headers, reserved-field tampering, layout mismatches,
    /// out-of-bounds extents, and [`Slot::Recovery`] (RO recovery continues in
    /// place and never enters a slot via handoff).
    #[must_use]
    pub fn from_rw_handoff(
        handoff: ActiveSlotHandoff,
        expected_layout: SlotLayout,
        flash_base: u64,
        flash_capacity: u32,
    ) -> Option<Self> {
        if handoff.recovery_reason != 0
            || handoff.tpm_present > 1
            || handoff.trial_active > 1
            || handoff.sync_pending > 1
        {
            return None;
        }
        let layout = handoff.layout()?;
        if layout != expected_layout || layout.validate(flash_capacity).is_err() {
            return None;
        }
        let slot = RwSlot::from_slot(handoff.slot()?)?;
        handoff.journal_rebuild()?;
        let extent = layout.extent(slot.as_slot())?;
        let base = flash_base.checked_add(u64::from(extent.offset))?;
        let size = u64::from(extent.size);
        base.checked_add(size)?;
        Some(Self {
            ffs: fstart_core::description::Range::new(base, size),
            mode: BootMode::RwSlot { slot, handoff },
        })
    }

    /// The region the first stage found, in a later stage that got its handoff
    /// through memory the firmware owns. `layout`, `flash_base` and `capacity`
    /// as in [`Self::from_rw_handoff`]; `ro_ffs` is RO's FFS.
    #[must_use]
    pub fn from_handoff(
        handoff: ActiveSlotHandoff,
        layout: SlotLayout,
        flash_base: u64,
        capacity: u32,
        ro_ffs: fstart_core::description::Range,
    ) -> Option<Self> {
        if !handoff.is_recovery() {
            return Self::from_rw_handoff(handoff, layout, flash_base, capacity);
        }
        let reason = RecoveryReason::from_wire(handoff.recovery_reason)?;
        (handoff.layout()? == layout).then(|| Self::recovery(ro_ffs, handoff, reason))
    }

    /// Slot handoff produced by RO selection, or `None` for a plain image.
    #[must_use]
    pub const fn handoff(&self) -> Option<&ActiveSlotHandoff> {
        match &self.mode {
            BootMode::Plain => None,
            BootMode::RwSlot { handoff, .. } | BootMode::RoRecovery { handoff, .. } => {
                Some(handoff)
            }
        }
    }

    /// The journal context for confirming this boot and installing an update.
    ///
    /// RO may replace a slot only when none is bootable. After a failed
    /// journal write the recorded fallback can be the one good slot left, so
    /// that recovery gets no updater.
    pub fn update_context(&self) -> Option<TrialConfirm> {
        match &self.mode {
            BootMode::RwSlot { handoff, .. }
            | BootMode::RoRecovery {
                handoff,
                reason: RecoveryReason::NoValidRwSlot | RecoveryReason::RequestedRecovery,
            } => handoff.trial_confirm(),
            BootMode::Plain | BootMode::RoRecovery { .. } => None,
        }
    }

    /// Why RO fell back to booting itself, when this is an RO recovery boot.
    #[must_use]
    pub const fn recovery_reason(&self) -> Option<RecoveryReason> {
        match self.mode {
            BootMode::RoRecovery { reason, .. } => Some(reason),
            BootMode::Plain | BootMode::RwSlot { .. } => None,
        }
    }

    /// The authenticated RW slot this stage runs from, or `None` when running
    /// from RO (plain or recovery).
    #[must_use]
    pub const fn rw_slot(&self) -> Option<RwSlot> {
        match self.mode {
            BootMode::RwSlot { slot, .. } => Some(slot),
            BootMode::Plain | BootMode::RoRecovery { .. } => None,
        }
    }

    /// Human-readable name for logs and boot tests: `"slot A"`, `"slot B"`,
    /// `"RO recovery"`, or `"RO"`.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self.mode {
            BootMode::RwSlot {
                slot: RwSlot::A, ..
            } => "slot A",
            BootMode::RwSlot {
                slot: RwSlot::B, ..
            } => "slot B",
            BootMode::RoRecovery { .. } => "RO recovery",
            BootMode::Plain => "RO",
        }
    }
}

/// Metadata extracted from a verified slot's `Root`.
#[derive(Debug, Clone, Copy)]
struct VerifiedSlot {
    fw_version: u32,
    security_version: u64,
    root_digest: [u8; 32],
}

fn verify_slot(
    media: &(impl BootMedia + ?Sized),
    extent: SlotExtent,
    base_policy: &RootPolicy<'_>,
    min_security_version: u64,
) -> Option<(VerifiedSlot, AuthenticatedRoot)> {
    let slice = SliceBootMedia::new(media, extent.offset as usize, extent.size as usize)?;
    let policy = RootPolicy {
        image_family: base_policy.image_family,
        minimum_security_version: base_policy
            .minimum_security_version
            .max(min_security_version),
        image_size: extent.size as u64,
        max_directory_size: base_policy.max_directory_size,
        keys: base_policy.keys,
    };
    let (root, root_digest) = read_boot_root_with_digest(&slice, 0, &policy).ok()?;
    Some((
        VerifiedSlot {
            fw_version: root.root().fw_version,
            security_version: root.root().security_version,
            root_digest,
        },
        root,
    ))
}

fn try_fallback<V, Verify>(
    layout: SlotLayout,
    preferred: Slot,
    min_security_version: u64,
    record: Option<SlotStateRecord>,
    no_fallback_reason: RecoveryReason,
    verify: &mut Verify,
) -> SlotDecision<V>
where
    Verify: FnMut(RwSlot, SlotExtent, u64) -> Option<(VerifiedSlot, V)>,
{
    if let Some(slot) = RwSlot::from_slot(preferred)
        && let Some(extent) = layout.extent(slot.as_slot())
        && let Some((meta, root)) = verify(slot, extent, min_security_version)
    {
        return SlotDecision::BootRw {
            slot,
            extent,
            root,
            root_digest: meta.root_digest,
            record,
            trial_active: false,
            sync_pending: false,
            journal_rebuild: None,
        };
    }
    SlotDecision::BootRecovery(no_fallback_reason)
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
/// verifies (no RW fallback). Two different verifying images fall back to RO
/// with `reason`.
fn select_without_journal<V, Verify>(
    layout: SlotLayout,
    min_security_version: u64,
    reason: RecoveryReason,
    verify: &mut Verify,
) -> SlotDecision<V>
where
    Verify: FnMut(RwSlot, SlotExtent, u64) -> Option<(VerifiedSlot, V)>,
{
    let mut verified = |slot: RwSlot| {
        let extent = layout.extent(slot.as_slot())?;
        verify(slot, extent, min_security_version).map(|(meta, root)| (slot, extent, meta, root))
    };
    let boot = |(slot, extent, meta, root): (RwSlot, SlotExtent, VerifiedSlot, V),
                fallback: Slot| {
        SlotDecision::BootRw {
            slot,
            extent,
            root,
            root_digest: meta.root_digest,
            record: None,
            trial_active: false,
            sync_pending: false,
            journal_rebuild: Some(fallback),
        }
    };
    let slot_a = verified(RwSlot::A);
    let slot_b = verified(RwSlot::B);
    match (slot_a, slot_b) {
        (Some(a), Some(b)) if a.2.root_digest == b.2.root_digest => boot(a, Slot::B),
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
    let status = scan.status;
    select_slot_with(
        layout,
        media.size(),
        selector_policy,
        status,
        policy.minimum_security_version,
        |_slot, extent, min_sec| verify_slot(media, extent, policy, min_sec),
        |rec| append_ro(flash, layout, scan, rec),
    )
}

/// Pure decision core shared by [`select_slot_scanned`] and formal proofs.
fn select_slot_with<V, Verify, Append>(
    layout: SlotLayout,
    media_size: usize,
    selector_policy: SelectorPolicy,
    status: ScanStatus,
    min_security_version: u64,
    mut verify: Verify,
    mut append: Append,
) -> SlotDecision<V>
where
    Verify: FnMut(RwSlot, SlotExtent, u64) -> Option<(VerifiedSlot, V)>,
    Append: FnMut(&SlotStateRecord) -> bool,
{
    let Ok(capacity) = u32::try_from(media_size) else {
        return SlotDecision::BootRecovery(RecoveryReason::InvalidLayout);
    };
    if layout.validate(capacity).is_err() {
        return SlotDecision::BootRecovery(RecoveryReason::InvalidLayout);
    }

    match status {
        ScanStatus::Conflict => select_without_journal(
            layout,
            min_security_version,
            RecoveryReason::JournalConflict,
            &mut verify,
        ),
        ScanStatus::Corrupt => select_without_journal(
            layout,
            min_security_version,
            RecoveryReason::JournalCorrupt,
            &mut verify,
        ),
        ScanStatus::Blank if selector_policy.provisioned => select_without_journal(
            layout,
            min_security_version,
            RecoveryReason::JournalCorrupt,
            &mut verify,
        ),
        ScanStatus::Blank => {
            // Factory bring-up with blank journal: try Slot A, then Slot B, then recovery.
            for slot in [RwSlot::A, RwSlot::B] {
                if let Some(extent) = layout.extent(slot.as_slot())
                    && let Some((meta, root)) = verify(slot, extent, min_security_version)
                {
                    return SlotDecision::BootRw {
                        slot,
                        extent,
                        root,
                        root_digest: meta.root_digest,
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
                // Interrupted install: fall back to the untouched slot (or RO recovery).
                try_fallback(
                    layout,
                    record.fallback_slot,
                    min_security_version,
                    Some(record),
                    RecoveryReason::NoValidRwSlot,
                    &mut verify,
                )
            }
            Phase::Stable | Phase::FloorPending | Phase::Syncing => {
                if let Some(active) = RwSlot::from_slot(record.active_slot)
                    && let Some(extent) = layout.extent(active.as_slot())
                    && let Some((meta, root)) = verify(active, extent, min_security_version)
                    && record.matches_root_digest(&meta.root_digest)
                {
                    return SlotDecision::BootRw {
                        slot: active,
                        extent,
                        root,
                        root_digest: meta.root_digest,
                        record: Some(record),
                        trial_active: false,
                        sync_pending: record.phase == Phase::Syncing,
                        journal_rebuild: None,
                    };
                }
                if record.phase == Phase::FloorPending {
                    return floor_pending_fallback(
                        layout,
                        min_security_version,
                        record,
                        &mut verify,
                        &mut append,
                    );
                }
                if record.phase == Phase::Stable {
                    return stable_fallback(
                        layout,
                        min_security_version,
                        record,
                        &mut verify,
                        &mut append,
                    );
                }
                try_fallback(
                    layout,
                    record.fallback_slot,
                    min_security_version,
                    Some(record),
                    RecoveryReason::NoValidRwSlot,
                    &mut verify,
                )
            }
            Phase::Trial => select_trial(
                layout,
                min_security_version,
                record,
                &mut verify,
                &mut append,
            ),
        },
    }
}

/// `Stable` whose active slot failed Root authentication: never roll back below
/// `record.sec_version`, and persist `next_load_fallback` so the broken slot is
/// not retried on every boot.
fn stable_fallback<V, Verify, Append>(
    layout: SlotLayout,
    min_security_version: u64,
    record: SlotStateRecord,
    verify: &mut Verify,
    append: &mut Append,
) -> SlotDecision<V>
where
    Verify: FnMut(RwSlot, SlotExtent, u64) -> Option<(VerifiedSlot, V)>,
    Append: FnMut(&SlotStateRecord) -> bool,
{
    let Some(fallback) = RwSlot::from_slot(record.fallback_slot) else {
        return SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot);
    };
    let Some(extent) = layout.extent(fallback.as_slot()) else {
        return SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot);
    };
    let fallback_floor = min_security_version.max(record.sec_version);
    let Some((meta, root)) = verify(fallback, extent, fallback_floor) else {
        return SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot);
    };
    let Some(switched) =
        record.next_load_fallback(meta.fw_version, meta.security_version, &meta.root_digest)
    else {
        return SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot);
    };
    if !append(&switched) {
        return SlotDecision::BootRecovery(RecoveryReason::JournalWriteError);
    }
    SlotDecision::BootRw {
        slot: fallback,
        extent,
        root,
        root_digest: meta.root_digest,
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
fn floor_pending_fallback<V, Verify, Append>(
    layout: SlotLayout,
    min_security_version: u64,
    record: SlotStateRecord,
    verify: &mut Verify,
    append: &mut Append,
) -> SlotDecision<V>
where
    Verify: FnMut(RwSlot, SlotExtent, u64) -> Option<(VerifiedSlot, V)>,
    Append: FnMut(&SlotStateRecord) -> bool,
{
    let Some(fallback) = RwSlot::from_slot(record.fallback_slot) else {
        return SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot);
    };
    let Some(extent) = layout.extent(fallback.as_slot()) else {
        return SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot);
    };
    let Some((meta, root)) = verify(fallback, extent, min_security_version) else {
        return SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot);
    };
    let Some(syncing) =
        record.next_load_fallback(meta.fw_version, meta.security_version, &meta.root_digest)
    else {
        // A different image in the fallback slot: booting it would drop the
        // pending floor advance.
        return SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot);
    };
    let committed = append(&syncing);
    SlotDecision::BootRw {
        slot: fallback,
        extent,
        root,
        root_digest: meta.root_digest,
        record: Some(if committed { syncing } else { record }),
        trial_active: false,
        sync_pending: committed,
        journal_rebuild: None,
    }
}

fn select_trial<V, Verify, Append>(
    layout: SlotLayout,
    min_security_version: u64,
    record: SlotStateRecord,
    verify: &mut Verify,
    append: &mut Append,
) -> SlotDecision<V>
where
    Verify: FnMut(RwSlot, SlotExtent, u64) -> Option<(VerifiedSlot, V)>,
    Append: FnMut(&SlotStateRecord) -> bool,
{
    let verified = if record.tries_left > 0 {
        RwSlot::from_slot(record.active_slot)
            .and_then(|active| {
                let extent = layout.extent(active.as_slot())?;
                verify(active, extent, min_security_version)
                    .map(|(meta, root)| (active, extent, meta, root))
            })
            .filter(|(_, _, meta, _)| record.matches_root_digest(&meta.root_digest))
    } else {
        None
    };

    let Some((active, extent, meta, root)) = verified else {
        // Trial exhausted OR candidate failed verification: verify
        // the fallback slot first so the persisted Stable record
        // binds the fallback slot's actual Root digest and versions
        // (otherwise the *next* cold boot would reject it).
        if let Some(fallback) = RwSlot::from_slot(record.fallback_slot)
            && let Some(fb_extent) = layout.extent(fallback.as_slot())
            && let Some((fb_meta, fb_root)) = verify(fallback, fb_extent, min_security_version)
        {
            let persisted = record
                .next_trial_exhausted(
                    fb_meta.fw_version,
                    fb_meta.security_version,
                    &fb_meta.root_digest,
                )
                .filter(|next| append(next))
                .unwrap_or(record);
            return SlotDecision::BootRw {
                slot: fallback,
                extent: fb_extent,
                root: fb_root,
                root_digest: fb_meta.root_digest,
                record: Some(persisted),
                trial_active: false,
                sync_pending: false,
                journal_rebuild: None,
            };
        }
        if let Some(next) = record.next_trial_exhausted_to_recovery() {
            let _ = append(&next);
        }
        return SlotDecision::BootRecovery(RecoveryReason::NoValidRwSlot);
    };

    // Commit the trial debit BEFORE jumping to RW. If the debit
    // cannot be persisted, do NOT jump to the untrusted trial slot.
    let Some(debited) = record.next_try_debit() else {
        return try_fallback(
            layout,
            record.fallback_slot,
            min_security_version,
            Some(record),
            RecoveryReason::JournalWriteError,
            verify,
        );
    };
    if !append(&debited) {
        return try_fallback(
            layout,
            record.fallback_slot,
            min_security_version,
            Some(record),
            RecoveryReason::JournalWriteError,
            verify,
        );
    }

    SlotDecision::BootRw {
        slot: active,
        extent,
        root,
        root_digest: meta.root_digest,
        record: Some(debited),
        trial_active: true,
        sync_pending: false,
        journal_rebuild: None,
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    fn any_slot() -> Slot {
        match kani::any::<u8>() % 3 {
            0 => Slot::A,
            1 => Slot::B,
            _ => Slot::Recovery,
        }
    }

    fn any_phase() -> Phase {
        match kani::any::<u8>() % 6 {
            0 => Phase::Stable,
            1 => Phase::Installing,
            2 => Phase::Trial,
            3 => Phase::FloorPending,
            4 => Phase::Recovery,
            _ => Phase::Syncing,
        }
    }

    fn any_extent() -> SlotExtent {
        SlotExtent {
            offset: kani::any(),
            size: kani::any(),
        }
    }

    fn any_layout() -> SlotLayout {
        if kani::any() {
            SlotLayout::RoA {
                state_sector_0: kani::any(),
                state_sector_1: kani::any(),
                slot_a: any_extent(),
            }
        } else {
            SlotLayout::RoAB {
                state_sector_0: kani::any(),
                state_sector_1: kani::any(),
                slot_a: any_extent(),
                slot_b: any_extent(),
            }
        }
    }

    fn any_record() -> SlotStateRecord {
        SlotStateRecord {
            phase: any_phase(),
            active_slot: any_slot(),
            fallback_slot: any_slot(),
            tries_left: kani::any(),
            flags: kani::any(),
            fw_version: kani::any(),
            seq: kani::any(),
            sec_version: kani::any(),
            last_attempt_ver: kani::any(),
            last_attempt_status: kani::any(),
            root_digest: kani::any(),
        }
    }

    fn any_scan_status() -> ScanStatus {
        match kani::any::<u8>() % 4 {
            0 => ScanStatus::Blank,
            1 => ScanStatus::Corrupt,
            2 => ScanStatus::Conflict,
            _ => ScanStatus::Valid {
                active_sector: kani::any::<u8>() & 1,
                record: any_record(),
            },
        }
    }

    /// Every region `select_slot_with` returns for booting was verified in
    /// that call against at least the effective floor (with its exact extent
    /// and Root digest), or is RO (`BootRecovery`).
    #[kani::proof]
    fn verify_select_slot_only_boots_verified_slot_or_ro() {
        let layout = any_layout();
        let media_size: usize = kani::any();
        let selector_policy = SelectorPolicy {
            provisioned: kani::any(),
        };
        let status = any_scan_status();
        let min_security_version: u64 = kani::any();

        let mut verified_a: Option<(SlotExtent, [u8; 32], u64)> = None;
        let mut verified_b: Option<(SlotExtent, [u8; 32], u64)> = None;

        let decision = select_slot_with(
            layout,
            media_size,
            selector_policy,
            status,
            min_security_version,
            |slot, extent, floor| {
                // `select_slot_with` must never weaken the caller's floor.
                assert!(floor >= min_security_version);
                if !kani::any::<bool>() {
                    return None;
                }
                let security_version: u64 = kani::any();
                kani::assume(security_version >= floor);
                let meta = VerifiedSlot {
                    fw_version: kani::any(),
                    security_version,
                    root_digest: kani::any(),
                };
                match slot {
                    RwSlot::A => verified_a = Some((extent, meta.root_digest, security_version)),
                    RwSlot::B => verified_b = Some((extent, meta.root_digest, security_version)),
                }
                Some((meta, ()))
            },
            |_rec| kani::any::<bool>(),
        );

        match decision {
            SlotDecision::BootRw {
                slot,
                extent,
                root_digest,
                ..
            } => {
                let capacity = u32::try_from(media_size).expect("validated media_size fits u32");
                assert!(layout.validate(capacity).is_ok());
                assert_eq!(layout.extent(slot.as_slot()), Some(extent));
                let observed = match slot {
                    RwSlot::A => verified_a,
                    RwSlot::B => verified_b,
                };
                let (v_extent, v_digest, v_sec) =
                    observed.expect("returned RW slot must have been verified in this call");
                assert_eq!(v_extent, extent);
                assert_eq!(v_digest, root_digest);
                assert!(v_sec >= min_security_version);
                match slot {
                    RwSlot::A => {
                        kani::cover!(true, "verified slot A selected");
                    }
                    RwSlot::B => {
                        kani::cover!(true, "verified slot B selected");
                    }
                }
            }
            SlotDecision::BootRecovery(_) => {
                kani::cover!(true, "RO recovery selected");
            }
        }
    }
}

#[cfg(all(test, feature = "ffs-signature"))]
mod tests;
