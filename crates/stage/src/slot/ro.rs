// SPDX-License-Identifier: MIT OR Apache-2.0
//! RO stage of RO/A/B firmware updates.

use fstart_core::ffs::trust::TrustBlock;
use fstart_core::services::BootMedia;
use fstart_crypto::digest::Sha256Hasher;
use fstart_driver_tpm::Transport;
use fstart_driver_tpm::tpm20::{self, StartupType};
use fstart_ffs::mark;
pub use fstart_ffs::root::BootstrapDescriptor;
use fstart_ffs::root::{AuthenticatedRoot, RootPolicy};
pub use fstart_ffs::root::{BootstrapRole, SlotContract, StageContract, StageStart};
use fstart_ffs::slot_state::{SlotExtent, SlotLayout};

use super::choice::{self, Candidate, Shown};
use super::{ActiveSlotHandoff, RecoveryReason, RwSlot, tries};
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

/// A resume is not a new boot attempt. Its store must still match the
/// confirmed image before the platform returns to the sleeping OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    Reset,
    Resume,
}

#[derive(Debug, Clone, Copy)]
pub struct RoPolicy {
    pub start: Start,
    /// Flash bytes the slot layout must fit in (RO excluded).
    pub flash_capacity: u32,
    pub tpm: TpmFloorPolicy,
    pub rollback_nv_index: u32,
    pub stage: SlotContract,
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
    /// The slot is not confirmed, and this start took one of its tries.
    pub trial_active: bool,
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
            self.trial_active,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoRecovery {
    pub reason: RecoveryReason,
    /// A requested recovery retains the last intact confirmed release's update floor.
    pub minimum_fw_version: u32,
    pub effective_floor: u64,
    pub ro_security_version: u64,
}

impl RoRecovery {
    pub fn handoff(&self, layout: SlotLayout) -> ActiveSlotHandoff {
        ActiveSlotHandoff::from_recovery(
            layout,
            self.effective_floor,
            self.ro_security_version,
            self.minimum_fw_version,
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
    choice::Recovery { reason, retained }: choice::Recovery,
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
        minimum_fw_version: retained.map_or(0, |release| release.fw_version),
        effective_floor: retained.map_or(effective_floor, |release| {
            effective_floor.max(release.security_version)
        }),
        ro_security_version,
    })
}

/// Stream-hash a slot stage entry in place against `descriptor.stored_digest`
/// without copying or decompressing it into its target memory window.
pub fn verify_stage_digest<M: BootMedia + ?Sized>(
    media: &SliceBootMedia<'_, M>,
    descriptor: &BootstrapDescriptor,
) -> Result<(), LoadError> {
    verify_range(
        media,
        descriptor.offset,
        descriptor.stored_size,
        &descriptor.stored_digest,
    )
}

fn verify_range<M: BootMedia + ?Sized>(
    media: &SliceBootMedia<'_, M>,
    offset: u64,
    size: u64,
    expected: &[u8; 32],
) -> Result<(), LoadError> {
    let end = offset.checked_add(size).ok_or(LoadError::Bounds)?;
    if end > media.size() as u64 {
        return Err(LoadError::Bounds);
    }
    let mut hasher = Sha256Hasher::new();
    // Keep room for the rest of the loader on a cache-as-RAM stack.
    let mut buf = [0u8; 512];
    let mut pos = usize::try_from(offset).map_err(|_| LoadError::Bounds)?;
    let mut remaining = usize::try_from(size).map_err(|_| LoadError::Bounds)?;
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
    if &hasher.finalize() != expected {
        return Err(LoadError::StoredDigest);
    }
    Ok(())
}

/// Platform-supplied verification of extra in-place assets in an authenticated
/// slot directory (for example Intel `fsp-m`/`fsp-s`). Non-FSP boards use
/// [`NoExtraAssets`], keeping `DirectoryView` out of small bootblocks.
pub trait SlotAssetCheck {
    fn check<M: BootMedia + ?Sized>(
        media: &SliceBootMedia<'_, M>,
        directory: fstart_ffs::root::DirectoryRef,
    ) -> Result<(), LoadError>;
}

/// No extra in-place assets beyond the bootstrap stages (zero code size).
pub struct NoExtraAssets;

impl SlotAssetCheck for NoExtraAssets {
    #[inline(always)]
    fn check<M: BootMedia + ?Sized>(
        _: &SliceBootMedia<'_, M>,
        _: fstart_ffs::root::DirectoryRef,
    ) -> Result<(), LoadError> {
        Ok(())
    }
}

/// Verify any listed in-place data files referenced by an already-authenticated
/// slot directory so a confirmed slot with damaged assets falls back to its
/// peer or RO recovery instead of halting.
pub fn verify_in_place_assets<M: BootMedia + ?Sized>(
    media: &SliceBootMedia<'_, M>,
    directory: fstart_ffs::root::DirectoryRef,
    names: &[&str],
) -> Result<(), LoadError> {
    let dir_off = usize::try_from(directory.offset).map_err(|_| LoadError::Bounds)?;
    let dir_size = usize::try_from(directory.size).map_err(|_| LoadError::Bounds)?;
    let dir_bytes = media.map(dir_off, dir_size).ok_or(LoadError::Bounds)?;
    let view = fstart_ffs::DirectoryView::parse(dir_bytes).map_err(|_| LoadError::StoredDigest)?;
    for &name in names {
        let (offset, size, digest) = match view.in_place_data_file(name) {
            Ok(found) => found,
            Err(fstart_ffs::ReaderError::FileNotFound) => continue,
            Err(_) => return Err(LoadError::StoredDigest),
        };
        verify_range(media, offset, u64::from(size), &digest)?;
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

/// A slot with a valid root for a stage this platform can start.
struct Found {
    extent: SlotExtent,
    root: AuthenticatedRoot,
    root_digest: [u8; 32],
    stage: BootstrapDescriptor,
    /// The counter of its mark.
    mark: Option<u32>,
}

impl Found {
    fn version(&self) -> u64 {
        self.root.root().security_version
    }

    /// A mark says this copy worked once. If a later stage or slot-local FSP
    /// component has since been damaged we must reject the whole chain before
    /// jumping: a confirmed slot spends no tries, so failing in bootblock or
    /// postcar would otherwise loop.
    fn verify_successors<A: SlotAssetCheck, M: BootMedia + ?Sized>(
        &self,
        media: &SliceBootMedia<'_, M>,
    ) -> Result<(), LoadError> {
        let directory = self.root.directory();
        verify_range(media, directory.offset, directory.size, &directory.digest)?;
        if self.stage.role == BootstrapRole::First {
            for stage in self
                .root
                .descriptors()
                .iter()
                .flatten()
                .filter(|d| d.role != BootstrapRole::First)
            {
                verify_stage_digest(media, stage)?;
            }
            A::check(media, *directory)?;
        }
        Ok(())
    }

    /// Hash every stage where it is, without loading one.
    fn verify<A: SlotAssetCheck, M: BootMedia + ?Sized>(&self, media: &M) -> Result<(), LoadError> {
        let (at, size) = (self.extent.offset as usize, self.extent.size as usize);
        let slice = SliceBootMedia::new(media, at, size).ok_or(LoadError::Bounds)?;
        self.verify_successors::<A, M>(&slice)?;
        verify_stage_digest(&slice, &self.stage)
    }
}

/// Read a slot's root, versions and mark, for the choice and for the TPM floor.
/// The stage itself is not checked: loading it does that.
fn read_slot<M: BootMedia + ?Sized>(
    media: &M,
    extent: SlotExtent,
    trust: &TrustBlock,
    contract: &SlotContract,
) -> Option<Found> {
    let slot = SliceBootMedia::new(media, extent.offset as usize, extent.size as usize)?;
    let policy = RootPolicy {
        image_family: trust.image_family,
        minimum_security_version: trust.minimum_security_version.get(),
        image_size: extent.size.into(),
        max_directory_size: MAX_DIRECTORY_SIZE,
        keys: trust.valid_keys(),
    };
    let (root, root_digest) = read_boot_root_with_digest(&slot, 0, &policy).ok()?;
    // Each stage's verified loader checks the digest before executing it.
    let stage = contract.admit(root.root(), |_| true)?;
    let mut marks = [0; mark::MARKS_SIZE];
    let read = slot.read_at(mark::MARKS_OFFSET, &mut marks).ok()?;
    Some(Found {
        extent,
        root,
        root_digest,
        stage,
        mark: (read == marks.len())
            .then(|| mark::counter(&marks, &root_digest))
            .flatten(),
    })
}

fn load_slot<A: SlotAssetCheck, M: BootMedia + ?Sized, E>(
    media: &M,
    found: &Found,
    stage: &StageContract,
    load: &mut LoadStage<'_, M, E>,
) -> Result<E, LoadError> {
    let extent = found.extent;
    let slice = SliceBootMedia::new(media, extent.offset as usize, extent.size as usize)
        .ok_or(LoadError::Bounds)?;
    found.verify_successors::<A, M>(&slice)?;
    let writable = [MemoryWindow {
        start: stage.load_addr,
        size: stage.capacity,
    }];
    let policy = MemoryPolicy {
        writable: &writable,
        reserved: &[],
        entry_alignment: 1,
    };
    load(&slice, &found.stage, &policy)
}

/// The lowest security version of the slots, if every one of them is valid,
/// marked as booted well, and at least at `minimum`.
fn confirmed_version<A: SlotAssetCheck, M: BootMedia + ?Sized>(
    media: &M,
    layout: SlotLayout,
    slots: &[Option<Found>; 2],
    minimum: u64,
) -> Option<u64> {
    let count = if layout.is_ab() { 2 } else { 1 };
    let mut lowest = u64::MAX;
    for slot in &slots[..count] {
        let version = slot.as_ref().filter(|slot| slot.mark.is_some())?.version();
        lowest = lowest.min(version);
    }
    // The versions are checked first: a boot with nothing to raise does not
    // hash the stages.
    if lowest < minimum {
        return None;
    }
    for slot in slots[..count].iter().flatten() {
        slot.verify::<A, M>(media).ok()?;
    }
    Some(lowest)
}

/// Read the TPM's minimum security version, raise it to that of the slots
/// ([`confirmed_version`]), and lock it. Nothing that runs later can write or
/// delete it: its index is write-locked and the platform hierarchy is off.
///
/// No slot is refused by a raise, as each has at least that version. `None`
/// without a TPM. The caller releases the TPM.
#[expect(clippy::too_many_arguments, reason = "RO's slots and policy")]
fn init_tpm<A: SlotAssetCheck, M: BootMedia + ?Sized, T: Transport + ?Sized>(
    label: &str,
    policy: &RoPolicy,
    trust: &TrustBlock,
    ro_security_version: u64,
    layout: SlotLayout,
    slots: &[Option<Found>; 2],
    media: &M,
    tpm: Option<&mut T>,
) -> Result<Option<u64>, Halt> {
    let startup = match policy.start {
        Start::Reset => StartupType::Clear,
        Start::Resume => StartupType::State,
    };
    let started = match tpm {
        Some(tpm) => match tpm20::startup(tpm, startup) {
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
    if policy.start == Start::Reset
        && floor < limit
        && let Some(version) = confirmed_version::<A, M>(media, layout, slots, floor + 1)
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

/// Run the RO stage: the TPM floor, the choice of a slot, and loading it.
/// Writes no flash.
///
/// If the OS asked for it ([`tries::request_recovery`]), RO starts itself once
/// instead of a slot. That takes no try, and the policy for an RO below the
/// floor holds: if it would halt, the request is dropped.
///
/// The platform enters the slot right after this returns: if the slot is not
/// confirmed, the start is counted.
///
/// `ro_security_version` is RO's own security version, checked against the
/// effective rollback floor if RO must boot itself ([`RoBelowFloorPolicy`]).
/// `storage` holds the tries ([`tries`]) and `media` maps the slots. `tpm` is the
/// probed TPM 2.0 FIFO transport, if one answered. `load` places the stage
/// ([`LoadStage`]).
#[expect(
    clippy::too_many_arguments,
    reason = "the RO stage's devices and policy"
)]
pub fn run<M, T, E>(
    label: &str,
    layout: SlotLayout,
    trust: &TrustBlock,
    ro_security_version: u64,
    policy: &RoPolicy,
    storage: &(impl tries::Storage + ?Sized),
    media: &M,
    tpm: Option<&mut T>,
    load: &mut LoadStage<'_, M, E>,
) -> Result<RoBoot<E>, Halt>
where
    M: BootMedia + ?Sized,
    T: Transport + ?Sized,
{
    run_with_assets::<NoExtraAssets, M, T, E>(
        label,
        layout,
        trust,
        ro_security_version,
        policy,
        storage,
        media,
        tpm,
        load,
    )
}

/// Like [`run`], also verifying platform-supplied in-place slot assets `A`.
#[expect(
    clippy::too_many_arguments,
    reason = "the RO stage's devices and policy"
)]
pub fn run_with_assets<A, M, T, E>(
    label: &str,
    layout: SlotLayout,
    trust: &TrustBlock,
    ro_security_version: u64,
    policy: &RoPolicy,
    storage: &(impl tries::Storage + ?Sized),
    media: &M,
    mut tpm: Option<&mut T>,
    load: &mut LoadStage<'_, M, E>,
) -> Result<RoBoot<E>, Halt>
where
    A: SlotAssetCheck,
    M: BootMedia + ?Sized,
    T: Transport + ?Sized,
{
    let valid_layout = layout.validate(policy.flash_capacity).is_ok();
    if !valid_layout {
        fstart_log::error!("{}: invalid A/B slot layout", label);
    }
    let mut found = [RwSlot::A, RwSlot::B].map(|slot| {
        let extent = layout.extent(slot.as_slot()).filter(|_| valid_layout)?;
        read_slot(media, extent, trust, &policy.stage)
    });

    let mut floor = trust.minimum_security_version.get();
    if policy.tpm == TpmFloorPolicy::Disabled {
        fstart_log::info!("{}: TPM rollback floor disabled by board policy", label);
    } else {
        let ro = ro_security_version;
        let tpm_floor = init_tpm::<A, M, T>(
            label,
            policy,
            trust,
            ro,
            layout,
            &found,
            media,
            tpm.as_deref_mut(),
        );
        // The slot or the payload claims it again.
        if let Some(tpm) = tpm {
            tpm.release();
        }
        floor = floor.max(tpm_floor?.unwrap_or_default());
    }
    for (slot, name) in found.iter_mut().zip(["A", "B"]) {
        if slot.as_ref().is_some_and(|slot| slot.version() < floor) {
            fstart_log::warn!(
                "{}: slot {} is below security version {}",
                label,
                name,
                floor
            );
            *slot = None;
        }
    }

    let mut slots = [RwSlot::A, RwSlot::B].map(|slot| {
        let found = found[slot.index()].as_ref()?;
        Some(Candidate {
            fw_version: found.root.root().fw_version,
            security_version: found.version(),
            mark: found.mark,
            tries: match policy.start {
                Start::Reset => tries::left(storage, slot, &found.root_digest),
                Start::Resume => 0,
            },
        })
    });
    let recovery = match policy.start {
        Start::Reset => {
            let halts = policy.ro_below_floor == RoBelowFloorPolicy::Halt;
            tries::take_recovery(storage, !(halts && ro_security_version < floor))
        }
        Start::Resume => tries::in_recovery(storage),
    };
    let started = if recovery {
        // No slot is loaded, which would have shown the damaged ones.
        for (slot, found) in slots.iter_mut().zip(&found) {
            if found
                .as_ref()
                .is_some_and(|found| found.verify::<A, M>(media).is_err())
            {
                *slot = None;
            }
        }
        None
    } else {
        choice::start(
            &mut slots,
            |slot| {
                let found = found[slot.index()].as_ref()?;
                load_slot::<A, M, E>(media, found, policy.stage.entry(), load)
                    .inspect_err(|error| {
                        fstart_log::error!("{}: slot {}: {:?}", label, slot.name(), *error);
                    })
                    .ok()
            },
            |slot| {
                let found = found[slot.index()].as_ref();
                found.is_some_and(|found| tries::take(storage, slot, &found.root_digest))
            },
        )
    };

    let started =
        started.and_then(|(slot, stage)| Some((slot, stage, found[slot.index()].take()?)));
    let [a, b] = slots.map(Shown::Slot);
    let b = if layout.is_ab() { b } else { Shown::Absent };
    let Some((slot, stage, found)) = started else {
        let decision = choice::recovery(&slots, valid_layout.then_some(layout), recovery);
        fstart_log::warn!("{}: starting RO (A: {}; B: {})", label, a, b);
        let ro = boot_ro(label, decision, floor, ro_security_version, policy)?;
        if policy.start == Start::Reset {
            if recovery {
                tries::restore(storage);
            } else {
                tries::settle(storage);
            }
        }
        return Ok(RoBoot::Ro(ro));
    };
    let trial_active = found.mark.is_none();
    if !trial_active && policy.start == Start::Reset {
        tries::settle(storage);
    }
    let why = if trial_active {
        "to try it"
    } else {
        "confirmed"
    };
    fstart_log::info!(
        "{}: starting slot {}, {} (A: {}; B: {})",
        label,
        slot.name(),
        why,
        a,
        b,
    );
    Ok(RoBoot::Rw(RwBoot {
        slot,
        extent: found.extent,
        root: found.root,
        root_digest: found.root_digest,
        trial_active,
        effective_floor: floor,
        stage,
    }))
}

#[cfg(test)]
#[path = "ro_tests.rs"]
mod tests;
