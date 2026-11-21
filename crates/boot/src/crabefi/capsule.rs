// SPDX-License-Identifier: MIT OR Apache-2.0
//! fstart `CapsuleBackend` for CrabEFI Capsule-on-Disk updates.
//!
//! Bridges CrabEFI's FMP capsule applier directly to
//! [`fstart_core::services::FlashRegion`], fstart's RO-owned [`SlotLayout`],
//! two-sector `SLOT_STATE` journal, and Ed25519 authentication against RO's
//! `FSTART_TRUST` keys (both the outer `WIN_CERTIFICATE_UEFI_GUID` capsule
//! signature and inner RW `Root` preflight).

use crabefi::{CapsuleBackend, FirmwareInfo, FirmwareSlots, FmapRegion, StorageError};
use fstart_core::ffs::{Signature, SignatureKind, VerificationKey};
use fstart_core::services::{FlashRegion, ServiceError};
use fstart_ffs::root::{ROOT_SIZE, RootPolicy, authenticate_root};
use fstart_ffs::slot_state::{
    FSTART_ED25519_CAPSULE_CERT_TYPE_GUID, SECTOR_SIZE, Slot, SlotExtent, SlotLayout, TrialConfirm,
    begin_install, capsule_auth_digest, commit_trial,
};

pub const REGION_RW_A: &str = "RW_A";
pub const REGION_RW_B: &str = "RW_B";
/// Logical single-image RMAP region resolved by [`FstartCapsuleBackend`] to
/// the inactive slot (in RO/A/B) or `RW_A` (in RO/A recovery), so one capsule
/// carries a single RW FFS image rather than duplicating it for A and B.
pub const REGION_RW_SLOT: &str = "RW_SLOT";

fn map_service_error(err: ServiceError) -> StorageError {
    match err {
        ServiceError::InvalidParam => StorageError::InvalidArgument,
        ServiceError::NotSupported => StorageError::NotSupported,
        ServiceError::Timeout => StorageError::Timeout,
        _ => StorageError::IoError,
    }
}

/// Verified metadata for a staged inactive slot awaiting `activate_slot`.
#[derive(Debug, Clone, Copy)]
struct StagedSlot {
    target: Slot,
    fw_version: u32,
    sec_version: u64,
    root_digest: [u8; 32],
}

/// Configuration for [`FstartCapsuleBackend`], derived from RO's `TrustBlock`
/// and authenticated slot handoff.
pub struct CapsuleConfig<'a> {
    pub flash_capacity: u32,
    /// The running slot as RO handed it over. Without a TPM floor
    /// (`has_tpm_floor == false`, demo builds) trial confirmation marks the
    /// slot `Stable` directly instead of entering `Phase::FloorPending`.
    pub slot: TrialConfirm,
    pub image_family: [u8; 16],
    pub root_keys: &'a [VerificationKey],
    pub firmware_info: FirmwareInfo,
}

pub struct FstartCapsuleBackend<'a, F, L> {
    flash: F,
    lock_fn: L,
    slot: TrialConfirm,
    image_family: [u8; 16],
    root_keys: &'a [VerificationKey],
    firmware_info: FirmwareInfo,
    regions: [FmapRegion; 3],
    region_count: usize,
    staged: Option<StagedSlot>,
    /// Latched once a trial has been committed during this boot so a second
    /// capsule in `\EFI\UpdateCapsule\` cannot clobber the committed trial.
    activated_this_boot: bool,
}

fn make_fmap_region(name: &str, extent: SlotExtent) -> FmapRegion {
    FmapRegion {
        name: name.parse().unwrap_or_default(),
        offset: extent.offset,
        size: extent.size,
    }
}

impl<'a, F: FlashRegion, L: FnMut() -> Result<(), StorageError>> FstartCapsuleBackend<'a, F, L> {
    /// Construct a validated capsule backend with a mandatory hardware SPI
    /// lockdown callback `lock_fn`.
    pub fn new(flash: F, lock_fn: L, config: CapsuleConfig<'a>) -> Result<Self, StorageError> {
        config
            .slot
            .layout
            .validate(config.flash_capacity)
            .map_err(|_| StorageError::InvalidArgument)?;

        let empty = make_fmap_region("", SlotExtent { offset: 0, size: 0 });
        let (regions, region_count) = match config.slot.layout {
            SlotLayout::RoA { slot_a, .. } => (
                [
                    make_fmap_region(REGION_RW_SLOT, slot_a),
                    make_fmap_region(REGION_RW_A, slot_a),
                    empty,
                ],
                2,
            ),
            SlotLayout::RoAB { slot_a, slot_b, .. } => {
                let target_ext = match config.slot.running_slot {
                    Slot::A => slot_b,
                    Slot::B | Slot::Recovery => slot_a,
                };
                (
                    [
                        make_fmap_region(REGION_RW_SLOT, target_ext),
                        make_fmap_region(REGION_RW_A, slot_a),
                        make_fmap_region(REGION_RW_B, slot_b),
                    ],
                    3,
                )
            }
        };
        Ok(Self {
            flash,
            lock_fn,
            slot: config.slot,
            image_family: config.image_family,
            root_keys: config.root_keys,
            firmware_info: config.firmware_info,
            regions,
            region_count,
            staged: None,
            activated_this_boot: false,
        })
    }

    #[cfg(test)]
    pub(crate) fn flash_mut(&mut self) -> &mut F {
        &mut self.flash
    }

    /// Engage hardware SPI write-protection locks before launching any
    /// third-party EFI code, option ROM, or bootloader.
    pub fn lock_flash(&mut self) -> Result<(), StorageError> {
        (self.lock_fn)()
    }

    fn slot_for_name(&self, name: &str) -> Option<(Slot, SlotExtent)> {
        let layout = self.slot.layout;
        let slot = match name {
            REGION_RW_SLOT => match self.slot.running_slot {
                Slot::A if layout.is_ab() => Slot::B,
                Slot::B if layout.is_ab() => Slot::A,
                Slot::Recovery => Slot::A,
                _ => return None,
            },
            REGION_RW_A => Slot::A,
            REGION_RW_B => Slot::B,
            _ => return None,
        };
        let extent = layout.extent(slot)?;
        Some((slot, extent))
    }

    /// The fallback a trial started from this boot records: the running
    /// slot in RO/A/B, RO recovery otherwise.
    fn install_fallback(&self) -> Slot {
        if self.slot.layout.is_ab() && self.slot.running_slot != Slot::Recovery {
            self.slot.running_slot
        } else {
            Slot::Recovery
        }
    }

    /// Firmware-level journal maintenance at the health point
    /// ([`fstart_ffs::slot_state::confirm_trial_and_sync`]): trial
    /// confirmation, power-fail-safe sync-before-bump, and repairs.
    ///
    /// Call once the platform reaches the health point, before locking SPI
    /// flash and launching third-party EFI code.
    pub fn confirm_trial_if_active(&mut self) -> Result<bool, StorageError> {
        fstart_ffs::slot_state::confirm_trial_and_sync(&mut self.flash, &mut self.slot)
            .map_err(map_service_error)
    }
}

impl<F: FlashRegion, L: FnMut() -> Result<(), StorageError>> CapsuleBackend
    for FstartCapsuleBackend<'_, F, L>
{
    fn firmware_info(&self) -> Option<&FirmwareInfo> {
        Some(&self.firmware_info)
    }

    fn verify_vendor_capsule_auth(
        &self,
        cert_type: &[u8; 16],
        cert_data: &[u8],
        monotonic_count: u64,
        signed_image: &[u8],
    ) -> bool {
        if cert_type != &FSTART_ED25519_CAPSULE_CERT_TYPE_GUID {
            return false;
        }
        let Ok(sig_bytes): Result<[u8; 64], _> = cert_data.try_into() else {
            return false;
        };
        let digest = capsule_auth_digest(signed_image, monotonic_count);
        self.root_keys
            .iter()
            .filter(|k| k.signature_kind() == Some(SignatureKind::Ed25519))
            .any(|key| {
                let sig = Signature::ed25519(key.key_id, sig_bytes);
                fstart_crypto::verify::verify_signature(&digest, &sig, key).is_ok()
            })
    }

    fn fmap_regions(&mut self) -> &[FmapRegion] {
        &self.regions[..self.region_count]
    }

    fn running_firmware_offset(&self) -> Option<u32> {
        self.slot
            .layout
            .extent(self.slot.running_slot)
            .map(|e| e.offset)
    }

    fn firmware_slots(&mut self) -> Option<FirmwareSlots> {
        let (layout, running) = (self.slot.layout, self.slot.running_slot);
        if !layout.is_ab() || running == Slot::Recovery {
            return None;
        }
        let inactive = running.other_rw()?;
        let running_ext = layout.extent(running)?;
        let inactive_ext = layout.extent(inactive)?;
        let running_name = if running == Slot::A {
            REGION_RW_A
        } else {
            REGION_RW_B
        };
        let inactive_name = if inactive == Slot::A {
            REGION_RW_A
        } else {
            REGION_RW_B
        };
        Some(FirmwareSlots {
            running: make_fmap_region(running_name, running_ext),
            inactive: make_fmap_region(inactive_name, inactive_ext),
        })
    }

    fn firmware_slots_expected(&mut self) -> bool {
        self.slot.layout.is_ab() && self.slot.running_slot != Slot::Recovery
    }

    fn write_firmware_region(
        &mut self,
        region_name: &str,
        offset: u32,
        data: &[u8],
    ) -> Result<(), StorageError> {
        // Refuse installing while a trial or sync is unconfirmed, or after a
        // capsule has already been activated in this boot (prevents a second
        // capsule file from clobbering the committed trial before reset).
        if self.slot.trial_active || self.slot.sync_pending || self.activated_this_boot {
            return Err(StorageError::AccessDenied);
        }

        let (target, extent) = self
            .slot_for_name(region_name)
            .ok_or(StorageError::InvalidArgument)?;

        // Never overwrite the running slot (in either RO/A/B or RO/A).
        // RO/A updates must be applied from RO recovery (`running_slot == Recovery`).
        if target == self.slot.running_slot {
            return Err(StorageError::WriteProtected);
        }

        // Enforce whole-slot write at offset 0 so preflight auth cannot be bypassed.
        if offset != 0 || data.len() != extent.size as usize || data.len() < ROOT_SIZE {
            return Err(StorageError::InvalidArgument);
        }

        // Preflight Ed25519 Root verification BEFORE erasing anything.
        let policy = RootPolicy {
            image_family: self.image_family,
            minimum_security_version: self.slot.effective_floor,
            image_size: extent.size as u64,
            max_directory_size: 64 * 1024,
            keys: self.root_keys,
        };
        let auth = authenticate_root(&policy, &data[..ROOT_SIZE]).map_err(|err| {
            let reason = match err {
                fstart_ffs::root::RootError::InvalidFormat => "InvalidFormat",
                fstart_ffs::root::RootError::UnsupportedVersion => "UnsupportedVersion",
                fstart_ffs::root::RootError::OutOfBounds => "OutOfBounds",
                fstart_ffs::root::RootError::PolicyRejected => "PolicyRejected",
                fstart_ffs::root::RootError::SignatureInvalid => "SignatureInvalid",
                fstart_ffs::root::RootError::UnsupportedAlgorithm => "UnsupportedAlgorithm",
                fstart_ffs::root::RootError::DigestMismatch => "DigestMismatch",
            };
            fstart_log::warn!(
                "fstart capsule: rejected RW Root preflight (floor={}, err={})",
                self.slot.effective_floor,
                reason
            );
            StorageError::InvalidArgument
        })?;
        let fw_version = auth.root().fw_version;
        let sec_version = auth.root().security_version;
        if fw_version < self.firmware_info.lowest_supported_version {
            fstart_log::warn!(
                "fstart capsule: rejected fw_version={} < LSV={}",
                fw_version,
                self.firmware_info.lowest_supported_version
            );
            return Err(StorageError::InvalidArgument);
        }
        let root_digest = fstart_crypto::digest::hash_sha256(&data[..ROOT_SIZE]);

        let fallback = self.install_fallback();
        begin_install(
            &mut self.flash,
            &self.slot,
            target,
            fallback,
            fw_version,
            sec_version,
            &root_digest,
        )
        .map_err(|err| {
            fstart_log::warn!("fstart capsule: SLOT_STATE refuses an install now");
            map_service_error(err)
        })?;

        self.flash
            .erase(extent.offset, extent.size)
            .map_err(map_service_error)?;
        let programmed_len = data
            .iter()
            .rposition(|&b| b != fstart_ffs::slot_state::ERASED_BYTE)
            .map_or(0, |last| last + 1);
        if programmed_len > 0 {
            self.flash
                .program(extent.offset, &data[..programmed_len])
                .map_err(map_service_error)?;
        }

        let staged = StagedSlot {
            target,
            fw_version,
            sec_version,
            root_digest,
        };

        // In RO/A or Recovery mode, CrabEFI uses its direct-apply path (where
        // firmware_slots() is None) and does not call verify_region or
        // activate_slot. Perform full readback verification and commit Trial
        // here so the freshly written slot boots on reset.
        if !self.slot.layout.is_ab() || self.slot.running_slot == Slot::Recovery {
            let mut verify_buf = [0u8; SECTOR_SIZE];
            let mut off = 0u32;
            while (off as usize) < data.len() {
                let chunk = (data.len() - off as usize).min(SECTOR_SIZE);
                let abs = extent
                    .offset
                    .checked_add(off)
                    .ok_or(StorageError::InvalidArgument)?;
                self.flash
                    .read(abs, &mut verify_buf[..chunk])
                    .map_err(map_service_error)?;
                if verify_buf[..chunk] != data[off as usize..off as usize + chunk] {
                    return Err(StorageError::IoError);
                }
                off += chunk as u32;
            }
            commit_trial(
                &mut self.flash,
                &self.slot,
                staged.target,
                fallback,
                staged.fw_version,
                staged.sec_version,
                &staged.root_digest,
            )
            .map_err(map_service_error)?;
            self.activated_this_boot = true;
            return Ok(());
        }

        self.staged = Some(staged);
        Ok(())
    }

    fn read_firmware_region(
        &mut self,
        region_name: &str,
        offset: u32,
        buffer: &mut [u8],
    ) -> Result<(), StorageError> {
        let (_, extent) = self
            .slot_for_name(region_name)
            .ok_or(StorageError::InvalidArgument)?;
        let end = offset
            .checked_add(u32::try_from(buffer.len()).map_err(|_| StorageError::InvalidArgument)?)
            .ok_or(StorageError::InvalidArgument)?;
        if end > extent.size {
            return Err(StorageError::InvalidArgument);
        }
        let abs = extent
            .offset
            .checked_add(offset)
            .ok_or(StorageError::InvalidArgument)?;
        self.flash.read(abs, buffer).map_err(map_service_error)
    }

    fn activate_slot(&mut self, slot: &FmapRegion) -> Result<(), StorageError> {
        let (target, extent) = self
            .slot_for_name(slot.name.as_str())
            .ok_or(StorageError::InvalidArgument)?;
        let staged = self.staged.ok_or(StorageError::InvalidArgument)?;
        if staged.target != target {
            return Err(StorageError::InvalidArgument);
        }

        // Re-read and re-authenticate the on-flash Root before activating.
        let mut root_buf = [0u8; ROOT_SIZE];
        self.flash
            .read(extent.offset, &mut root_buf)
            .map_err(map_service_error)?;
        let on_flash_digest = fstart_crypto::digest::hash_sha256(&root_buf);
        if on_flash_digest != staged.root_digest {
            return Err(StorageError::IoError);
        }

        let fallback = self.install_fallback();
        commit_trial(
            &mut self.flash,
            &self.slot,
            staged.target,
            fallback,
            staged.fw_version,
            staged.sec_version,
            &staged.root_digest,
        )
        .map_err(map_service_error)?;
        self.staged = None;
        self.activated_this_boot = true;
        Ok(())
    }

    fn platform_owns_trial(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use fstart_ffs::root::{DirectoryRef, Root, SIGNED_SIZE};
    use fstart_ffs::slot_state::{
        DEFAULT_TRIAL_ATTEMPTS, ERASED_BYTE, Phase, ScanStatus, SlotStateRecord, scan_journal,
    };
    use std::vec;
    use std::vec::Vec;

    struct MockFlash {
        data: Vec<u8>,
    }

    impl MockFlash {
        fn new(size: usize) -> Self {
            Self {
                data: vec![ERASED_BYTE; size],
            }
        }
    }

    impl FlashRegion for MockFlash {
        fn read(&mut self, offset: u32, buf: &mut [u8]) -> Result<(), ServiceError> {
            let off = offset as usize;
            let end = off
                .checked_add(buf.len())
                .ok_or(ServiceError::InvalidParam)?;
            if end > self.data.len() {
                return Err(ServiceError::InvalidParam);
            }
            buf.copy_from_slice(&self.data[off..end]);
            Ok(())
        }
        fn erase(&mut self, offset: u32, length: u32) -> Result<(), ServiceError> {
            let off = offset as usize;
            let len = length as usize;
            if !off.is_multiple_of(SECTOR_SIZE)
                || !len.is_multiple_of(SECTOR_SIZE)
                || off + len > self.data.len()
            {
                return Err(ServiceError::InvalidParam);
            }
            self.data[off..off + len].fill(ERASED_BYTE);
            Ok(())
        }
        fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), ServiceError> {
            let off = offset as usize;
            let end = off
                .checked_add(data.len())
                .ok_or(ServiceError::InvalidParam)?;
            if end > self.data.len() {
                return Err(ServiceError::InvalidParam);
            }
            for (dst, &src) in self.data[off..end].iter_mut().zip(data.iter()) {
                *dst &= src;
            }
            Ok(())
        }
    }

    fn make_slot_image(key: &SigningKey, fw_version: u32, sec_version: u64) -> (Vec<u8>, [u8; 32]) {
        let mut root = Root {
            security_version: sec_version,
            fw_version,
            image_family: *b"MJ11-TEST-FAMILY",
            key_id: 0,
            descriptors: [None, None],
            directory: DirectoryRef {
                offset: ROOT_SIZE as u64,
                size: 64,
                digest: [0x55; 32],
            },
            signature: [0; 64],
        };
        let unsigned = root.encode();
        root.signature = key.sign(&unsigned[..SIGNED_SIZE]).to_bytes();
        let root_bytes = root.encode();
        let digest = fstart_crypto::digest::hash_sha256(&root_bytes);
        let mut image = vec![0xaa; 0x2000];
        image[..ROOT_SIZE].copy_from_slice(&root_bytes);
        (image, digest)
    }

    #[test]
    fn ab_install_verify_activate_confirm_and_sync_before_bump() {
        let key = SigningKey::from_bytes(&[0x17; 32]);
        let vk = [VerificationKey::ed25519(0, key.verifying_key().to_bytes())];
        let layout = SlotLayout::RoAB {
            state_sector_0: 0x0000,
            state_sector_1: 0x1000,
            slot_a: SlotExtent {
                offset: 0x2000,
                size: 0x2000,
            },
            slot_b: SlotExtent {
                offset: 0x4000,
                size: 0x2000,
            },
        };

        let (img_v1, dig_v1) = make_slot_image(&key, 1, 1);
        let (img_v2, dig_v2) = make_slot_image(&key, 2, 2);

        let mut flash = MockFlash::new(0x6000);
        flash.data[0x2000..0x4000].copy_from_slice(&img_v1);

        let mut backend = FstartCapsuleBackend::new(
            flash,
            || Ok(()),
            CapsuleConfig {
                flash_capacity: 0x6000,
                slot: TrialConfirm {
                    layout,
                    running_slot: Slot::A,
                    running_fw_version: 1,
                    running_sec_version: 1,
                    running_root_digest: dig_v1,
                    effective_floor: 1,
                    has_tpm_floor: true,
                    tpm_floor: 1,
                    trial_active: false,
                    sync_pending: false,
                    journal_rebuild: None,
                },
                image_family: *b"MJ11-TEST-FAMILY",
                root_keys: &vk,
                firmware_info: FirmwareInfo {
                    guid: [0x11; 16],
                    version: 1,
                    lowest_supported_version: 1,
                    fw_size: 0x2000,
                },
            },
        )
        .unwrap();

        // Running slot A must be rejected.
        assert_eq!(
            backend.write_firmware_region(REGION_RW_A, 0, &img_v2),
            Err(StorageError::WriteProtected)
        );
        // Non-zero offset write must be rejected.
        assert_eq!(
            backend.write_firmware_region(REGION_RW_SLOT, 64, &img_v2[64..]),
            Err(StorageError::InvalidArgument)
        );
        // Tampered image must be rejected before erasing B.
        let mut bad_img = img_v2.clone();
        bad_img[10] ^= 0xff;
        assert_eq!(
            backend.write_firmware_region(REGION_RW_SLOT, 0, &bad_img),
            Err(StorageError::InvalidArgument)
        );
        assert!(
            backend.flash_mut().data[0x4000..0x6000]
                .iter()
                .all(|&b| b == ERASED_BYTE)
        );

        // Valid v2 writes via logical REGION_RW_SLOT -> Slot B, verifies readback, activates trial.
        backend
            .write_firmware_region(REGION_RW_SLOT, 0, &img_v2)
            .unwrap();
        let mut rb = vec![0u8; img_v2.len()];
        backend
            .read_firmware_region(REGION_RW_SLOT, 0, &mut rb)
            .unwrap();
        assert_eq!(rb, img_v2);

        let slots = backend.firmware_slots().unwrap();
        backend.activate_slot(&slots.inactive).unwrap();

        // A second capsule write in the same boot after activation must be rejected.
        assert_eq!(
            backend.write_firmware_region(REGION_RW_SLOT, 0, &img_v2),
            Err(StorageError::AccessDenied)
        );

        let scan = scan_journal(
            &backend.flash.data[0x0000..0x1000],
            &backend.flash.data[0x1000..0x2000],
        );
        let ScanStatus::Valid { record, .. } = scan.status else {
            panic!("expected valid trial record");
        };
        assert_eq!(record.phase, Phase::Trial);
        assert_eq!(record.active_slot, Slot::B);
        assert_eq!(record.tries_left, DEFAULT_TRIAL_ATTEMPTS);

        // Next boot: running Slot B in trial mode with sec_ver=2 > floor=1.
        // Installing a new capsule while trial_active must be refused!
        let flash2 = backend.flash;
        let mut backend2 = FstartCapsuleBackend::new(
            flash2,
            || Ok(()),
            CapsuleConfig {
                flash_capacity: 0x6000,
                slot: TrialConfirm {
                    layout,
                    running_slot: Slot::B,
                    running_fw_version: 2,
                    running_sec_version: 2,
                    running_root_digest: dig_v2,
                    effective_floor: 1,
                    has_tpm_floor: true,
                    tpm_floor: 1,
                    trial_active: true,
                    sync_pending: false,
                    journal_rebuild: None,
                },
                image_family: *b"MJ11-TEST-FAMILY",
                root_keys: &vk,
                firmware_info: FirmwareInfo {
                    guid: [0x11; 16],
                    version: 2,
                    lowest_supported_version: 1,
                    fw_size: 0x2000,
                },
            },
        )
        .unwrap();
        assert_eq!(
            backend2.write_firmware_region(REGION_RW_SLOT, 0, &img_v2),
            Err(StorageError::AccessDenied)
        );

        // confirm_trial_if_active writes Syncing -> copies & verifies B->A -> writes FloorPending.
        assert_eq!(backend2.confirm_trial_if_active(), Ok(true));
        assert_eq!(&backend2.flash.data[0x2000..0x4000], &img_v2[..]);
        let scan2 = scan_journal(
            &backend2.flash.data[0x0000..0x1000],
            &backend2.flash.data[0x1000..0x2000],
        );
        let ScanStatus::Valid { record: r2, .. } = scan2.status else {
            panic!("expected valid FloorPending record");
        };
        assert_eq!(r2.phase, Phase::FloorPending);
        assert_eq!(r2.fallback_slot, Slot::A);
        assert!(r2.is_confirmed());
        assert!(r2.is_sync_done());
    }

    #[test]
    fn crabefi_trial_check_and_rmap_delegate_to_platform_journal() {
        let key = SigningKey::from_bytes(&[0x29; 32]);
        let vk = [VerificationKey::ed25519(0, key.verifying_key().to_bytes())];
        let layout = SlotLayout::RoAB {
            state_sector_0: 0x0000,
            state_sector_1: 0x1000,
            slot_a: SlotExtent {
                offset: 0x2000,
                size: 0x2000,
            },
            slot_b: SlotExtent {
                offset: 0x4000,
                size: 0x2000,
            },
        };
        let (img_v1, dig_v1) = make_slot_image(&key, 1, 1);
        let (img_v2, _) = make_slot_image(&key, 2, 1);

        let mut flash = MockFlash::new(0x6000);
        flash.data[0x2000..0x4000].copy_from_slice(&img_v1);

        let mut backend = FstartCapsuleBackend::new(
            flash,
            || Ok(()),
            CapsuleConfig {
                flash_capacity: 0x6000,
                slot: TrialConfirm {
                    layout,
                    running_slot: Slot::A,
                    running_fw_version: 1,
                    running_sec_version: 1,
                    running_root_digest: dig_v1,
                    effective_floor: 1,
                    has_tpm_floor: true,
                    tpm_floor: 1,
                    trial_active: false,
                    sync_pending: false,
                    journal_rebuild: None,
                },
                image_family: *b"MJ11-TEST-FAMILY",
                root_keys: &vk,
                firmware_info: FirmwareInfo {
                    guid: [0x11; 16],
                    version: 1,
                    lowest_supported_version: 1,
                    fw_size: 0x2000,
                },
            },
        )
        .unwrap();

        // CrabEFI's own EFI-variable trial check must be a no-op because
        // platform_owns_trial() == true.
        assert!(!crabefi::efi::capsule::trial::check(&mut backend));

        // Build RMAP-suffixed single-image payload ("RW_SLOT\n") and verify
        // CrabEFI's RMAP validator maps it to the inactive slot (RW_B).
        let mut rmap_payload = img_v2.clone();
        let manifest = b"RW_SLOT\n";
        rmap_payload.extend_from_slice(manifest);
        rmap_payload.extend_from_slice(&(manifest.len() as u32).to_le_bytes());

        let approved = crabefi::efi::capsule::rmap::parse_and_validate_rmap(
            &rmap_payload,
            backend.fmap_regions(),
        )
        .unwrap();
        assert_eq!(approved.len(), 1);
        assert_eq!(approved[0].name.as_str(), REGION_RW_SLOT);
        let slots = backend.firmware_slots().unwrap();
        assert_eq!(approved[0].offset, slots.inactive.offset);
        assert_eq!(approved[0].size, slots.inactive.size);
    }

    #[test]
    fn ro_a_recovery_write_verifies_and_activates_trial_directly() {
        let key = SigningKey::from_bytes(&[0x31; 32]);
        let vk = [VerificationKey::ed25519(0, key.verifying_key().to_bytes())];
        let layout = SlotLayout::RoA {
            state_sector_0: 0x0000,
            state_sector_1: 0x1000,
            slot_a: SlotExtent {
                offset: 0x2000,
                size: 0x2000,
            },
        };
        let (img_v2, dig_v2) = make_slot_image(&key, 2, 1);
        let flash = MockFlash::new(0x4000);

        let mut backend = FstartCapsuleBackend::new(
            flash,
            || Ok(()),
            CapsuleConfig {
                flash_capacity: 0x4000,
                slot: TrialConfirm {
                    layout,
                    running_slot: Slot::Recovery,
                    running_fw_version: 0,
                    running_sec_version: 0,
                    running_root_digest: [0; 32],
                    effective_floor: 1,
                    has_tpm_floor: true,
                    tpm_floor: 1,
                    trial_active: false,
                    sync_pending: false,
                    journal_rebuild: None,
                },
                image_family: *b"MJ11-TEST-FAMILY",
                root_keys: &vk,
                firmware_info: FirmwareInfo {
                    guid: [0x11; 16],
                    version: 0,
                    lowest_supported_version: 1,
                    fw_size: 0x2000,
                },
            },
        )
        .unwrap();

        assert!(backend.firmware_slots().is_none());
        backend
            .write_firmware_region(REGION_RW_SLOT, 0, &img_v2)
            .unwrap();
        let scan = scan_journal(
            &backend.flash.data[0x0000..0x1000],
            &backend.flash.data[0x1000..0x2000],
        );
        let ScanStatus::Valid { record, .. } = scan.status else {
            panic!("expected Trial record after RO/A recovery write");
        };
        assert_eq!(record.phase, Phase::Trial);
        assert_eq!(record.active_slot, Slot::A);
        assert_eq!(record.fallback_slot, Slot::Recovery);
        assert_eq!(record.root_digest, dig_v2);
        // Second capsule in same boot must be refused.
        assert_eq!(
            backend.write_firmware_region(REGION_RW_SLOT, 0, &img_v2),
            Err(StorageError::AccessDenied)
        );
    }

    #[test]
    fn floor_pending_blocks_capsule_install_even_when_trial_and_sync_flags_clear() {
        // Simulates a responsive TPM whose NV floor advance failed in RO:
        // RO left SLOT_STATE in Phase::FloorPending and booted RW with
        // trial_active = false and sync_pending = false. CrabEFI must still
        // refuse any capsule install until RO durably finalizes the floor.
        let key = SigningKey::from_bytes(&[0x42; 32]);
        let vk = [VerificationKey::ed25519(0, key.verifying_key().to_bytes())];
        let layout = SlotLayout::RoAB {
            state_sector_0: 0x0000,
            state_sector_1: 0x1000,
            slot_a: SlotExtent {
                offset: 0x2000,
                size: 0x2000,
            },
            slot_b: SlotExtent {
                offset: 0x4000,
                size: 0x2000,
            },
        };
        let (img_v2, dig_v2) = make_slot_image(&key, 2, 2);
        let (img_v3, _dig_v3) = make_slot_image(&key, 3, 3);
        let mut flash = MockFlash::new(0x6000);
        // Populate both slots with synced v2 image and seed journal in FloorPending.
        flash.data[0x2000..0x4000].copy_from_slice(&img_v2);
        flash.data[0x4000..0x6000].copy_from_slice(&img_v2);
        let stable = SlotStateRecord::initial(Slot::A, Slot::B, 1, 1, &[0x11; 32]);
        let inst = stable
            .next_installing(Slot::B, Slot::A, 2, 2, &dig_v2)
            .unwrap();
        let trial = inst.next_trial(Slot::B, Slot::A, 3, 2, 2, &dig_v2).unwrap();
        let syncing = trial.next_syncing().unwrap();
        let floor_pending = syncing.next_confirm(true, true).unwrap();
        let enc = floor_pending.encode();
        flash.data[0x0000..enc.len()].copy_from_slice(&enc);
        let peer_before = flash.data[0x2000..0x4000].to_vec();

        let mut backend = FstartCapsuleBackend::new(
            flash,
            || Ok(()),
            CapsuleConfig {
                flash_capacity: 0x6000,
                slot: TrialConfirm {
                    layout,
                    running_slot: Slot::B,
                    running_fw_version: 2,
                    running_sec_version: 2,
                    running_root_digest: dig_v2,
                    effective_floor: 1,
                    has_tpm_floor: true,
                    tpm_floor: 1,
                    trial_active: false,
                    sync_pending: false,
                    journal_rebuild: None,
                },
                image_family: *b"MJ11-TEST-FAMILY",
                root_keys: &vk,
                firmware_info: FirmwareInfo {
                    guid: [0x22; 16],
                    version: 2,
                    lowest_supported_version: 1,
                    fw_size: 0x2000,
                },
            },
        )
        .unwrap();

        assert!(
            backend
                .write_firmware_region(REGION_RW_SLOT, 0, &img_v3)
                .is_err()
        );
        // Peer slot must remain untouched and SLOT_STATE must remain FloorPending.
        assert_eq!(backend.flash.data[0x2000..0x4000], peer_before);
        let scan = scan_journal(
            &backend.flash.data[0x0000..0x1000],
            &backend.flash.data[0x1000..0x2000],
        );
        assert!(matches!(
            scan.status,
            ScanStatus::Valid { record, .. }
                if record.phase == Phase::FloorPending && record.sec_version == 2
        ));
    }

    #[test]
    fn vendor_capsule_auth_verifies_ed25519_against_ro_root_keys() {
        use ed25519_dalek::{Signer, SigningKey};

        let key = SigningKey::from_bytes(&[0x5A; 32]);
        let other_key = SigningKey::from_bytes(&[0xA5; 32]);
        let vk = [VerificationKey::ed25519(0, key.verifying_key().to_bytes())];
        let layout = SlotLayout::RoAB {
            state_sector_0: 0x0000,
            state_sector_1: 0x1000,
            slot_a: SlotExtent {
                offset: 0x2000,
                size: 0x2000,
            },
            slot_b: SlotExtent {
                offset: 0x4000,
                size: 0x2000,
            },
        };
        let backend = FstartCapsuleBackend::new(
            MockFlash::new(0x6000),
            || Ok(()),
            CapsuleConfig {
                flash_capacity: 0x6000,
                slot: TrialConfirm {
                    layout,
                    running_slot: Slot::A,
                    running_fw_version: 1,
                    running_sec_version: 1,
                    running_root_digest: [0x11; 32],
                    effective_floor: 1,
                    has_tpm_floor: false,
                    tpm_floor: 0,
                    trial_active: false,
                    sync_pending: false,
                    journal_rebuild: None,
                },
                image_family: *b"TEST-CAPSULE-ED!",
                root_keys: &vk,
                firmware_info: FirmwareInfo {
                    guid: [0x33; 16],
                    version: 1,
                    lowest_supported_version: 1,
                    fw_size: 0x2000,
                },
            },
        )
        .unwrap();

        let payload = b"MSS1-signed-fmp-payload";
        let monotonic = 9u64;
        let digest = capsule_auth_digest(payload, monotonic);
        let sig = key.sign(&digest).to_bytes();

        // Valid signature over matching GUID, payload, and monotonic_count.
        assert!(backend.verify_vendor_capsule_auth(
            &FSTART_ED25519_CAPSULE_CERT_TYPE_GUID,
            &sig,
            monotonic,
            payload,
        ));
        // Wrong monotonic count rejected.
        assert!(!backend.verify_vendor_capsule_auth(
            &FSTART_ED25519_CAPSULE_CERT_TYPE_GUID,
            &sig,
            monotonic + 1,
            payload,
        ));
        // Wrong payload rejected.
        assert!(!backend.verify_vendor_capsule_auth(
            &FSTART_ED25519_CAPSULE_CERT_TYPE_GUID,
            &sig,
            monotonic,
            b"MSS1-tampered-payload!!",
        ));
        // Wrong CertType GUID rejected.
        let mut wrong_guid = FSTART_ED25519_CAPSULE_CERT_TYPE_GUID;
        wrong_guid[0] ^= 0xff;
        assert!(!backend.verify_vendor_capsule_auth(&wrong_guid, &sig, monotonic, payload));
        // Wrong signature length rejected.
        assert!(!backend.verify_vendor_capsule_auth(
            &FSTART_ED25519_CAPSULE_CERT_TYPE_GUID,
            &sig[..63],
            monotonic,
            payload,
        ));
        // Signature by untrusted key rejected.
        let bad_sig = other_key.sign(&digest).to_bytes();
        assert!(!backend.verify_vendor_capsule_auth(
            &FSTART_ED25519_CAPSULE_CERT_TYPE_GUID,
            &bad_sig,
            monotonic,
            payload,
        ));
    }
}
