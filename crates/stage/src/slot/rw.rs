// SPDX-License-Identifier: MIT OR Apache-2.0
//! Shared RW stage session for RO/A/B firmware updates.
//!
//! Counterpart to [`super::ro`]: owns the validated [`ActiveSlotHandoff`],
//! [`TrialConfirm`] state, software write-lock latch, idempotent trial
//! confirmation, active-slot `Root` re-authentication, and TCG PCR 0
//! measurement of RO's `TrustBlock` and the active slot's `Root` digest.
//!
//! Platforms supply their bounded [`FlashRegion`] and hardware lock closures
//! and hand the session to `fstart_payload::ab::boot`.

use fstart_core::ffs::trust::TrustBlock;
use fstart_core::services::{BootMedia, FlashRegion, ServiceError};
use fstart_ffs::root::{AuthenticatedRoot, RootError, RootPolicy};
use fstart_ffs::slot_state::{Slot, SlotLayout, TrialConfirm, confirm_trial_and_sync};
use portable_atomic::{AtomicBool, Ordering};

use super::ActiveSlotHandoff;
use crate::root::{MAX_DIRECTORY_SIZE, read_boot_root_with_digest};

/// [`FlashRegion`] wrapper enforcing a software write-lock latch and an
/// optional base-offset translation for subregion flash handles.
///
/// Reads always pass through; `program` and `erase` return
/// [`ServiceError::NotSupported`] once `locked` is set (which maps to
/// `StorageError::WriteProtected` in CrabEFI).
pub struct GuardedFlash<'a, F> {
    inner: F,
    base_offset: u32,
    locked: &'a AtomicBool,
}

impl<'a, F> GuardedFlash<'a, F> {
    /// Wrap a 0-based flash region with a software write-lock latch.
    pub const fn new(inner: F, locked: &'a AtomicBool) -> Self {
        Self {
            inner,
            base_offset: 0,
            locked,
        }
    }

    /// Wrap a subregion flash handle whose offset 0 corresponds to absolute
    /// flash address `base_offset`, translating absolute offsets down before
    /// forwarding to `inner`.
    pub const fn with_base(inner: F, base_offset: u32, locked: &'a AtomicBool) -> Self {
        Self {
            inner,
            base_offset,
            locked,
        }
    }
}

impl<F: FlashRegion> FlashRegion for GuardedFlash<'_, F> {
    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), ServiceError> {
        let rel = offset
            .checked_sub(self.base_offset)
            .ok_or(ServiceError::InvalidParam)?;
        self.inner.read(rel, bytes)
    }

    fn program(&mut self, offset: u32, bytes: &[u8]) -> Result<(), ServiceError> {
        if self.locked.load(Ordering::Acquire) {
            return Err(ServiceError::NotSupported);
        }
        let rel = offset
            .checked_sub(self.base_offset)
            .ok_or(ServiceError::InvalidParam)?;
        self.inner.program(rel, bytes)
    }

    fn erase(&mut self, offset: u32, length: u32) -> Result<(), ServiceError> {
        if self.locked.load(Ordering::Acquire) {
            return Err(ServiceError::NotSupported);
        }
        let rel = offset
            .checked_sub(self.base_offset)
            .ok_or(ServiceError::InvalidParam)?;
        self.inner.erase(rel, length)
    }
}

/// Shared RW A/B boot session constructed from RO's [`ActiveSlotHandoff`].
pub struct RwSession {
    handoff: ActiveSlotHandoff,
    trial: TrialConfirm,
    confirmed: AtomicBool,
    write_locked: AtomicBool,
}

impl RwSession {
    /// Validate RO's [`ActiveSlotHandoff`] (layout, slot, journal rebuild
    /// encoding, and embedded [`TrustBlock`] with at least one key) and create
    /// an RW session.
    pub fn from_handoff(handoff: ActiveSlotHandoff) -> Option<Self> {
        let trial = handoff.trial_confirm()?;
        trial.layout.validate(u32::MAX).ok()?;
        if trial.running_slot != Slot::Recovery && trial.layout.extent(trial.running_slot).is_none()
        {
            return None;
        }
        let _trust = handoff.trust_block()?;
        Some(Self {
            handoff,
            trial,
            confirmed: AtomicBool::new(false),
            write_locked: AtomicBool::new(false),
        })
    }

    pub const fn handoff(&self) -> &ActiveSlotHandoff {
        &self.handoff
    }

    pub const fn trial(&self) -> TrialConfirm {
        self.trial
    }

    pub const fn layout(&self) -> SlotLayout {
        self.trial.layout
    }

    pub const fn running_slot(&self) -> Slot {
        self.trial.running_slot
    }

    pub fn trust_block(&self) -> Option<TrustBlock> {
        self.handoff.trust_block()
    }

    /// Whether the software write-lock latch for A/B slots has been engaged.
    pub fn is_write_locked(&self) -> bool {
        self.write_locked.load(Ordering::Acquire)
    }

    /// Engage the software write-lock latch for A/B slots.
    pub fn mark_write_locked(&self) {
        self.write_locked.store(true, Ordering::Release);
    }

    /// Reference to the session's A/B write-lock latch.
    pub const fn write_lock_latch(&self) -> &AtomicBool {
        &self.write_locked
    }

    /// Wrap a 0-based flash handle with this session's write-lock latch.
    pub const fn guarded<F: FlashRegion>(&self, flash: F) -> GuardedFlash<'_, F> {
        GuardedFlash::new(flash, &self.write_locked)
    }

    /// Wrap a `base_offset`-relative subregion handle with this session's
    /// write-lock latch.
    pub const fn guarded_at<F: FlashRegion>(
        &self,
        flash: F,
        base_offset: u32,
    ) -> GuardedFlash<'_, F> {
        GuardedFlash::with_base(flash, base_offset, &self.write_locked)
    }

    /// Re-authenticate the active RW slot's `Root` at offset 0 of `media`
    /// against RO's `TrustBlock`, `effective_floor`, and `root_digest`.
    pub fn authenticate_slot_media(
        &self,
        media: &(impl BootMedia + ?Sized),
        slot_size: u64,
    ) -> Result<AuthenticatedRoot, RootError> {
        let trust = self.trust_block().ok_or(RootError::PolicyRejected)?;
        let policy = RootPolicy {
            image_family: trust.image_family,
            minimum_security_version: self.handoff.effective_floor.get(),
            image_size: slot_size,
            max_directory_size: MAX_DIRECTORY_SIZE,
            keys: trust.valid_keys(),
        };
        let (auth, digest) = read_boot_root_with_digest(media, 0, &policy)?;
        if digest != self.handoff.root_digest {
            return Err(RootError::DigestMismatch);
        }
        Ok(auth)
    }

    /// Confirm an active trial (including power-fail-safe sync-before-bump and
    /// journal repair) at most once per boot.
    ///
    /// Returns `Ok(true)` if the journal was updated, `Ok(false)` if already
    /// confirmed or no journal maintenance was needed.
    pub fn confirm_trial<F: FlashRegion>(
        &self,
        flash: &mut F,
        label: &str,
    ) -> Result<bool, &'static str> {
        if self.confirmed.load(Ordering::Acquire) {
            return Ok(false);
        }
        let mut trial = self.trial;
        let updated = confirm_trial_and_sync(flash, &mut trial).map_err(|_| {
            fstart_log::error!("{}: trial confirmation failed", label);
            "A/B trial confirmation failed"
        })?;
        self.confirmed.store(true, Ordering::Release);
        if updated {
            if self.trial.trial_active {
                fstart_log::info!(
                    "{}: trial confirmed (slot={} fw={} sec={})",
                    label,
                    self.trial.running_slot.name(),
                    self.trial.running_fw_version,
                    self.trial.running_sec_version,
                );
            } else {
                fstart_log::info!("{}: SLOT_STATE maintained", label);
            }
        }
        Ok(updated)
    }

    /// Extend PCR 0 with RO's `TrustBlock` and the active RW slot's `Root`
    /// digest, recording the physical addresses of both buffers in the TCG log.
    #[cfg(feature = "tcg")]
    pub fn measure_tpm(&self, handoff_addr: u64) {
        let trust_addr = handoff_addr
            .saturating_add(core::mem::offset_of!(ActiveSlotHandoff, trust_bytes) as u64);
        fstart_tcg::measure_blob(
            0,
            fstart_tcg::event::EV_S_CRTM_CONTENTS,
            "ro-trust",
            trust_addr,
            &self.handoff.trust_bytes,
        );
        let root_digest_addr = handoff_addr
            .saturating_add(core::mem::offset_of!(ActiveSlotHandoff, root_digest) as u64);
        fstart_tcg::measure_blob(
            0,
            fstart_tcg::event::EV_S_CRTM_CONTENTS,
            "rw-root",
            root_digest_addr,
            &self.handoff.root_digest,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fstart_core::ffs::trust::TRUST_SIZE;
    use fstart_ffs::slot_state::{SECTOR_SIZE, SlotExtent};
    use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

    struct MemFlash {
        data: [u8; 8 * 1024],
    }

    impl MemFlash {
        fn new() -> Self {
            Self {
                data: [0xff; 8 * 1024],
            }
        }
    }

    impl FlashRegion for MemFlash {
        fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), ServiceError> {
            let start = offset as usize;
            let end = start
                .checked_add(bytes.len())
                .ok_or(ServiceError::InvalidParam)?;
            let slice = self
                .data
                .get(start..end)
                .ok_or(ServiceError::InvalidParam)?;
            bytes.copy_from_slice(slice);
            Ok(())
        }

        fn program(&mut self, offset: u32, bytes: &[u8]) -> Result<(), ServiceError> {
            let start = offset as usize;
            let end = start
                .checked_add(bytes.len())
                .ok_or(ServiceError::InvalidParam)?;
            let slice = self
                .data
                .get_mut(start..end)
                .ok_or(ServiceError::InvalidParam)?;
            for (dst, &src) in slice.iter_mut().zip(bytes) {
                *dst &= src;
            }
            Ok(())
        }

        fn erase(&mut self, offset: u32, length: u32) -> Result<(), ServiceError> {
            let start = offset as usize;
            let end = start
                .checked_add(length as usize)
                .ok_or(ServiceError::InvalidParam)?;
            let slice = self
                .data
                .get_mut(start..end)
                .ok_or(ServiceError::InvalidParam)?;
            slice.fill(0xff);
            Ok(())
        }
    }

    #[test]
    fn guarded_flash_enforces_latch_and_base_offset() {
        let latch = AtomicBool::new(false);
        let mut raw = MemFlash::new();
        {
            let mut flash = GuardedFlash::with_base(&mut raw, 0x1000, &latch);
            assert_eq!(
                flash.read(0x0ff0, &mut [0; 4]),
                Err(ServiceError::InvalidParam)
            );
            assert!(flash.program(0x1000, &[0xaa, 0x55]).is_ok());

            let mut out = [0u8; 2];
            assert!(flash.read(0x1000, &mut out).is_ok());
            assert_eq!(out, [0xaa, 0x55]);

            latch.store(true, Ordering::Release);
            assert_eq!(
                flash.program(0x1004, &[0x11]),
                Err(ServiceError::NotSupported)
            );
            assert_eq!(
                flash.erase(0x1000, SECTOR_SIZE as u32),
                Err(ServiceError::NotSupported)
            );
            // Reads continue to work after write-lock.
            assert!(flash.read(0x1000, &mut out).is_ok());
            assert_eq!(out, [0xaa, 0x55]);
        }
    }

    #[derive(
        Clone, Copy, Debug, PartialEq, Eq, FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned,
    )]
    #[repr(C)]
    struct SampleTail {
        rom_page: u8,
        mode: u8,
        pad: [u8; 2],
        window_base: [u8; 8],
    }

    #[test]
    fn handoff_tail_round_trips() {
        let mut h = ActiveSlotHandoff {
            magic: super::super::HANDOFF_MAGIC,
            version: super::super::HANDOFF_VERSION,
            active_slot: Slot::A as u8,
            slot_count: 2,
            trial_active: 0,
            sync_pending: 0,
            journal_rebuild: super::super::JOURNAL_REBUILD_NONE,
            tpm_present: 1,
            reserved: [0; 1],
            state_sector_0: zerocopy::byteorder::U32::new(0x1000),
            state_sector_1: zerocopy::byteorder::U32::new(0x2000),
            slot_a_offset: zerocopy::byteorder::U32::new(0x1_0000),
            slot_a_size: zerocopy::byteorder::U32::new(0x1_0000),
            slot_b_offset: zerocopy::byteorder::U32::new(0x2_0000),
            slot_b_size: zerocopy::byteorder::U32::new(0x1_0000),
            fw_version: zerocopy::byteorder::U32::new(1),
            last_attempt_ver: zerocopy::byteorder::U32::new(1),
            last_attempt_status: zerocopy::byteorder::U32::new(0),
            effective_floor: zerocopy::byteorder::U64::new(1),
            sec_version: zerocopy::byteorder::U64::new(1),
            tpm_floor: zerocopy::byteorder::U64::new(1),
            ro_verify_us: zerocopy::byteorder::U64::new(4200),
            root_digest: [0x5a; 32],
            trust_bytes: [0u8; TRUST_SIZE],
            platform_tail: [0u8; super::super::PLATFORM_TAIL_SIZE],
        };
        let tail = SampleTail {
            rom_page: 1,
            mode: 2,
            pad: [0; 2],
            window_base: 0xff00_0000u64.to_le_bytes(),
        };
        assert!(h.set_tail(&tail));
        assert_eq!(h.tail::<SampleTail>(), Some(tail));
        assert_eq!(
            h.layout(),
            Some(SlotLayout::RoAB {
                state_sector_0: 0x1000,
                state_sector_1: 0x2000,
                slot_a: SlotExtent {
                    offset: 0x1_0000,
                    size: 0x1_0000,
                },
                slot_b: SlotExtent {
                    offset: 0x2_0000,
                    size: 0x1_0000,
                },
            })
        );
        let tc = h.trial_confirm().expect("trial_confirm");
        assert!(tc.has_tpm_floor);
        assert_eq!(tc.tpm_floor, 1);
    }
}
