//! CrabEFI parses the FMP envelope. Both an inactive slot and a recovery
//! repair use the same fstart transaction: install, read back, commit a trial.

use core::cell::Cell;
use crabefi::{CapsuleBackend, FirmwareInfo, FirmwareSlots, FmapRegion, StorageError};
use fstart_core::ffs::{Signature, trust::TrustBlock};
use fstart_core::services::{FlashRegion, ServiceError};
use fstart_ffs::capsule::{P384_CERT_TYPE, RW_SLOT, firmware_class};
use fstart_ffs::root::{
    ROOT_SIZE, Root, RootPolicy, SlotContract, authenticate_root, verify_digest,
};
use fstart_ffs::slot_state::{self, ERASED_BYTE, SECTOR_SIZE, Slot, TrialConfirm};

struct Verified {
    version: u32,
    security: u64,
    root_digest: [u8; 32],
    image_digest: [u8; 32],
}

/// The update of this boot. An attempt consumes it, even on an I/O error: RO
/// must see the journal before the next one.
enum Window {
    /// Nothing to install into: a trial or journal repair is pending, or this
    /// boot runs from the only slot.
    Maintenance,
    Ready {
        slot: Slot,
        region: FmapRegion,
        verified: Cell<Option<Verified>>,
    },
    /// Installed, and not yet compared with the image.
    Written {
        slot: Slot,
        region: FmapRegion,
        image: Verified,
    },
    /// Leave the journal alone: an install was attempted, or RO allows none.
    Closed,
    /// The flash is still locked from before a reset that kept the RAM. This
    /// boot ends in this full reset, before any update and before the OS.
    Locked(fn() -> !),
}

fn region(name: &str, offset: u32, size: u32) -> FmapRegion {
    FmapRegion {
        name: name.try_into().expect("fixed name fits FMAP"),
        offset,
        size,
    }
}

/// One boot's exclusive update writer. The flash uses the same offsets as RO.
pub struct SlotUpdate<F, L> {
    flash: F,
    lock: L,
    boot: Option<TrialConfirm>,
    stages: SlotContract,
    trust: TrustBlock,
    info: Option<FirmwareInfo>,
    capacity: u32,
    window: Window,
}

impl<F: FlashRegion, L: FnMut(&mut F) -> Result<(), ServiceError>> SlotUpdate<F, L> {
    /// `capacity` ends before the protected RO image. The lock must protect
    /// the journal and both slots. It runs on every boot, so a platform makes
    /// a writer even when RO allows no update (`boot` is `None`). `locked` is
    /// the full reset to do if the lock is already in effect.
    pub fn new(
        flash: F,
        capacity: u32,
        boot: Option<TrialConfirm>,
        trust: TrustBlock,
        stages: SlotContract,
        lock: L,
        locked: Option<fn() -> !>,
    ) -> Result<Self, StorageError> {
        let (info, window) = match &boot {
            Some(boot) => {
                let (info, window) = Self::open(boot, capacity, &trust)?;
                (Some(info), window)
            }
            None => (None, Window::Closed),
        };
        let window = locked.map_or(window, Window::Locked);
        Ok(Self {
            flash,
            lock,
            boot,
            trust,
            info,
            stages,
            window,
            capacity,
        })
    }

    fn open(
        boot: &TrialConfirm,
        capacity: u32,
        trust: &TrustBlock,
    ) -> Result<(FirmwareInfo, Window), StorageError> {
        boot.layout
            .validate(capacity)
            .map_err(|_| StorageError::InvalidArgument)?;
        let info = FirmwareInfo {
            guid: firmware_class(trust.image_family),
            version: boot.running_fw_version,
            lowest_supported_version: boot.running_fw_version,
            fw_size: boot
                .layout
                .extent(Slot::A)
                .ok_or(StorageError::InvalidArgument)?
                .size,
        };
        let target = boot.running_slot.other_rw().unwrap_or(Slot::A);
        let settled = !boot.trial_active && !boot.sync_pending && boot.journal_rebuild.is_none();
        let window = match boot.layout.extent(target) {
            Some(extent) if settled => Window::Ready {
                slot: target,
                region: region(RW_SLOT, extent.offset, extent.size),
                verified: Cell::new(None),
            },
            _ => Window::Maintenance,
        };
        Ok((info, window))
    }

    fn end_locked_boot(&self) {
        if let Window::Locked(full_reset) = self.window {
            fstart_log::log_str(
                fstart_log::Level::Info,
                "slot update: flash still locked, full reset",
            );
            full_reset()
        }
    }

    fn authenticate(&self, image: &[u8]) -> Option<Root> {
        let boot = self.boot.as_ref()?;
        if image.len() != self.info?.fw_size as usize {
            return None;
        }
        let policy = RootPolicy {
            image_family: self.trust.image_family,
            minimum_security_version: boot
                .effective_floor
                .max(self.trust.minimum_security_version.get()),
            image_size: image.len() as u64,
            max_directory_size: fstart_ffs::root::MAX_DIRECTORY_SIZE,
            keys: self.trust.valid_keys(),
        };
        let auth = authenticate_root(&policy, image.get(..ROOT_SIZE)?).ok()?;
        let root = auth.root();
        let bytes = |offset: u64, size: u64| {
            image
                .get(usize::try_from(offset).ok()?..)?
                .get(..usize::try_from(size).ok()?)
        };
        // A valid family signature alone does not make the stages runnable
        // here. Check them all before the first erase.
        self.stages.admit(root, |stage| {
            bytes(stage.offset, stage.stored_size)
                .is_some_and(|bytes| verify_digest(bytes, &stage.stored_digest).is_ok())
        })?;
        let dir = &root.directory;
        dir.verify_bytes(bytes(dir.offset, dir.size)?).ok()?;
        Some(*root)
    }
}

impl<F: FlashRegion, L: FnMut(&mut F) -> Result<(), ServiceError>> CapsuleBackend
    for SlotUpdate<F, L>
{
    fn firmware_info(&self) -> Option<&FirmwareInfo> {
        self.info.as_ref()
    }

    /// CrabEFI asks this first after it stored the variables the OS left in
    /// RAM, a capsule request among them, and before it takes that request.
    fn platform_owns_trial(&self) -> bool {
        self.end_locked_boot();
        true
    }

    fn lock_firmware(&mut self) -> Result<(), StorageError> {
        // The variables could not be stored.
        self.end_locked_boot();
        // A rejected update must not prevent protection. Do not repair a
        // fresh Installing record until RO has seen it on reset.
        if matches!(self.window, Window::Maintenance | Window::Ready { .. })
            && let Some(boot) = &mut self.boot
            && boot.running_slot != Slot::Recovery
            && slot_state::confirm_trial_and_sync(&mut self.flash, boot).is_err()
        {
            fstart_log::log_str(
                fstart_log::Level::Warn,
                "slot maintenance failed; retry on next boot",
            );
        }
        self.window = Window::Closed;
        (self.lock)(&mut self.flash).map_err(|_| StorageError::IoError)
    }

    fn verify_vendor_capsule_auth(
        &self,
        kind: &[u8; 16],
        cert: &[u8],
        count: u64,
        signed: &[u8],
    ) -> bool {
        use crabefi::efi::capsule::{fmp, rmap};
        let Window::Ready { verified, .. } = &self.window else {
            return false;
        };
        verified.set(None);
        if kind != &P384_CERT_TYPE {
            return false;
        }
        let Ok(bytes) = cert.try_into() else {
            return false;
        };
        let Ok((header, body)) = fmp::parse_fmp_payload_header(signed) else {
            return false;
        };
        let image = rmap::strip_rmap_manifest(body);
        let Some(root) = self.authenticate(image) else {
            return false;
        };
        if root.fw_version != header.firmware_version || count != u64::from(root.fw_version) {
            return false;
        }
        let Some(key) = self
            .trust
            .valid_keys()
            .iter()
            .find(|k| u32::from(k.key_id) == root.key_id)
        else {
            return false;
        };
        let signature = Signature::ecdsa_p384(key.key_id, bytes);
        if fstart_crypto::verify::verify_signature_parts(
            &[signed, &count.to_le_bytes()],
            &signature,
            key,
        )
        .is_err()
        {
            return false;
        }
        // CrabEFI gives the verifier a shared reference and calls the writer
        // later with the unwrapped bytes. Bind the two callbacks to one image.
        verified.set(Some(Verified {
            version: root.fw_version,
            security: root.security_version,
            root_digest: fstart_crypto::hash_sha256(&image[..ROOT_SIZE]),
            image_digest: fstart_crypto::hash_sha256(image),
        }));
        true
    }

    fn fmap_regions(&mut self) -> &[FmapRegion] {
        match &self.window {
            Window::Ready { region, .. } => core::slice::from_ref(region),
            _ => &[],
        }
    }

    /// CrabEFI writes, reads back and activates `inactive`, and takes no
    /// capsule with more than one item.
    fn firmware_slots(&mut self) -> Option<FirmwareSlots> {
        let Window::Ready { region: target, .. } = &self.window else {
            return None;
        };
        let boot = self.boot.as_ref()?;
        let running = match boot.layout.extent(boot.running_slot) {
            Some(extent) => region("RUNNING", extent.offset, extent.size),
            None => region("RO", self.capacity, 0),
        };
        Some(FirmwareSlots {
            running,
            inactive: target.clone(),
        })
    }

    fn write_firmware_region(
        &mut self,
        name: &str,
        offset: u32,
        data: &[u8],
    ) -> Result<(), StorageError> {
        let (
            Some(boot),
            Window::Ready {
                slot,
                region,
                verified,
            },
        ) = (&self.boot, &self.window)
        else {
            return Err(StorageError::WriteProtected);
        };
        if name != RW_SLOT || offset != 0 || data.len() != region.size as usize {
            return Err(StorageError::InvalidArgument);
        }
        let image = verified.take().ok_or(StorageError::AccessDenied)?;
        if fstart_crypto::hash_sha256(data) != image.image_digest {
            return Err(StorageError::AccessDenied);
        }
        let (slot, region) = (*slot, region.clone());
        self.window = Window::Closed;
        slot_state::begin_install(
            &mut self.flash,
            boot,
            slot,
            boot.running_slot,
            image.version,
            image.security,
            &image.root_digest,
        )
        .map_err(|_| StorageError::IoError)?;
        self.flash
            .erase(region.offset, region.size)
            .map_err(|_| StorageError::IoError)?;
        // Leave the Root erased until the body is complete, and the padding.
        for (offset, chunk) in (region.offset + ROOT_SIZE as u32..)
            .step_by(SECTOR_SIZE)
            .zip(data[ROOT_SIZE..].chunks(SECTOR_SIZE))
            .filter(|(_, chunk)| chunk.iter().any(|&byte| byte != ERASED_BYTE))
        {
            self.flash
                .program(offset, chunk)
                .map_err(|_| StorageError::IoError)?;
        }
        self.flash
            .program(region.offset, &data[..ROOT_SIZE])
            .map_err(|_| StorageError::IoError)?;
        self.window = Window::Written {
            slot,
            region,
            image,
        };
        Ok(())
    }

    fn read_firmware_region(
        &mut self,
        name: &str,
        offset: u32,
        buffer: &mut [u8],
    ) -> Result<(), StorageError> {
        let Window::Written { region, .. } = &self.window else {
            return Err(StorageError::NotSupported);
        };
        let end = u32::try_from(buffer.len())
            .ok()
            .and_then(|len| offset.checked_add(len));
        if name != RW_SLOT || end.is_none_or(|end| end > region.size) {
            return Err(StorageError::InvalidArgument);
        }
        self.flash
            .read(region.offset + offset, buffer)
            .map_err(|_| StorageError::IoError)
    }

    /// The slot reads back as written: start its trial.
    fn activate_slot(&mut self, _: &FmapRegion) -> Result<(), StorageError> {
        let (Some(boot), Window::Written { slot, image, .. }) = (&self.boot, &self.window) else {
            return Err(StorageError::WriteProtected);
        };
        let result = slot_state::commit_trial(
            &mut self.flash,
            boot,
            *slot,
            boot.running_slot,
            image.version,
            image.security,
            &image.root_digest,
        );
        self.window = Window::Closed;
        result.map(|_| ()).map_err(|_| StorageError::IoError)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crabefi::efi::capsule::{
        CapsuleResultStatus, apply::apply_capsule, process_pending_capsules, trial,
    };
    use crabefi::{CapsuleDelivery, CapsuleRegion};
    use fstart_core::ffs::{Compression, FileType, SegmentFlags, SegmentKind, VerificationKey};
    use fstart_ffs::builder::{
        BootRootConfig, FfsImageConfig, InputFile, InputRegion, InputSegment, build_image_with_root,
    };
    use fstart_ffs::root::{BootstrapRole, StageContract, StageStart};
    use fstart_ffs::slot_state::{Phase, SlotExtent, SlotLayout, SlotStateRecord, scan_journal};
    use p384::ecdsa::{SigningKey, signature::Signer};
    use std::{string::String, vec, vec::Vec};

    const FAMILY: [u8; 16] = *b"CAPSULE-TEST-FAM";
    const STAGE: StageContract = StageContract {
        role: BootstrapRole::Mainstage,
        load_addr: 0x100_0000,
        capacity: 0x1000,
        start: StageStart::Loaded {
            compression: Compression::None,
            workspace: 0x1000,
        },
    };
    const SLOT_SIZE: u32 = 0x4000;
    const SLOT_A: SlotExtent = SlotExtent {
        offset: 0x2000,
        size: SLOT_SIZE,
    };
    const SLOT_B: SlotExtent = SlotExtent {
        offset: 0x6000,
        size: SLOT_SIZE,
    };
    const CAPACITY: u32 = 0xa000;

    struct Nor {
        data: Vec<u8>,
        /// Bytes that no longer program, as a worn cell.
        stuck: Option<usize>,
        locked: bool,
    }

    impl FlashRegion for Nor {
        fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), ServiceError> {
            bytes.copy_from_slice(&self.data[offset as usize..][..bytes.len()]);
            Ok(())
        }
        fn program(&mut self, offset: u32, bytes: &[u8]) -> Result<(), ServiceError> {
            for (at, &byte) in (offset as usize..).zip(bytes) {
                if self.stuck != Some(at) {
                    self.data[at] &= byte;
                }
            }
            Ok(())
        }
        fn erase(&mut self, offset: u32, length: u32) -> Result<(), ServiceError> {
            self.data[offset as usize..][..length as usize].fill(ERASED_BYTE);
            Ok(())
        }
    }

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_slice(&[seed; 48]).unwrap()
    }

    fn slot(key: &SigningKey, fw_version: u32, load_addr: u64) -> Vec<u8> {
        let point = key.verifying_key().to_sec1_point(false);
        let config = FfsImageConfig {
            keys: vec![VerificationKey::ecdsa_p384(
                0,
                point.as_bytes()[1..].try_into().unwrap(),
            )],
            regions: vec![InputRegion::container(
                "rw",
                vec![InputFile {
                    name: "mainstage".into(),
                    file_type: FileType::StageCode,
                    segments: vec![InputSegment {
                        name: ".flat".into(),
                        kind: SegmentKind::Code,
                        data: vec![fw_version as u8; 256],
                        mem_size: None,
                        load_addr,
                        compression: Compression::None,
                        flags: SegmentFlags::CODE,
                    }],
                }],
            )],
        };
        let root = BootRootConfig {
            image_family: FAMILY,
            security_version: 0,
            fw_version,
            bootstrap: vec![("mainstage".into(), BootstrapRole::Mainstage)],
            root_at_start: true,
        };
        let sign = |bytes: &[u8]| -> Result<Signature, String> {
            let signature: p384::ecdsa::Signature = key.sign(bytes);
            Ok(Signature::ecdsa_p384(0, signature.to_bytes().into()))
        };
        let mut image = build_image_with_root(&config, &root, &sign).unwrap().image;
        image.resize(SLOT_SIZE as usize, ERASED_BYTE);
        image
    }

    fn capsule(image: &[u8], key: &SigningKey) -> Vec<u8> {
        fstart_image_build::capsule::sign(image, key).unwrap()
    }

    fn trust() -> TrustBlock {
        let mut trust = TrustBlock::placeholder();
        trust.image_family = FAMILY;
        let point = key(1).verifying_key().to_sec1_point(false);
        trust.keys[0] = VerificationKey::ecdsa_p384(0, point.as_bytes()[1..].try_into().unwrap());
        trust.set_key_count(1);
        trust
    }

    type Update = SlotUpdate<Nor, fn(&mut Nor) -> Result<(), ServiceError>>;

    /// Release 5 runs from slot A.
    fn release_5(stuck: Option<usize>, locked: Option<fn() -> !>) -> Update {
        let running = slot(&key(1), 5, STAGE.load_addr);
        let digest = fstart_crypto::hash_sha256(&running[..ROOT_SIZE]);
        let mut data = vec![ERASED_BYTE; CAPACITY as usize];
        for extent in [SLOT_A, SLOT_B] {
            data[extent.offset as usize..][..SLOT_SIZE as usize].copy_from_slice(&running);
        }
        let record = SlotStateRecord::initial(Slot::A, Slot::B, 5, 0, &digest).encode();
        data[..record.len()].copy_from_slice(&record);
        let boot = TrialConfirm {
            layout: SlotLayout::RoAB {
                state_sector_0: 0,
                state_sector_1: SECTOR_SIZE as u32,
                slot_a: SLOT_A,
                slot_b: SLOT_B,
            },
            running_slot: Slot::A,
            running_fw_version: 5,
            running_sec_version: 0,
            running_root_digest: digest,
            effective_floor: 0,
            has_tpm_floor: false,
            tpm_floor: 0,
            trial_active: false,
            sync_pending: false,
            journal_rebuild: None,
        };
        let flash = Nor {
            data,
            stuck,
            locked: false,
        };
        let lock: fn(&mut Nor) -> _ = |flash| {
            flash.locked = true;
            Ok(())
        };
        SlotUpdate::new(
            flash,
            CAPACITY,
            Some(boot),
            trust(),
            SlotContract::single(STAGE),
            lock,
            locked,
        )
        .unwrap()
    }

    /// CrabEFI applies `capsule` to [`release_5`] and locks.
    fn apply(capsule: &[u8], stuck: Option<usize>) -> (CapsuleResultStatus, Nor) {
        let mut update = release_5(stuck, None);
        let status = apply_capsule(capsule, &mut update).status;
        update.lock_firmware().unwrap();
        assert!(update.flash.locked);
        (status, update.flash)
    }

    fn phase(flash: &Nor) -> Phase {
        let (first, second) = flash.data[..2 * SECTOR_SIZE].split_at(SECTOR_SIZE);
        scan_journal(first, second).record().unwrap().phase
    }

    #[test]
    fn a_signed_release_starts_a_trial_in_the_other_slot() {
        let image = slot(&key(1), 6, STAGE.load_addr);
        let (status, flash) = apply(&capsule(&image, &key(1)), None);
        assert_eq!(status, CapsuleResultStatus::Success);
        assert_eq!(phase(&flash), Phase::Trial);
        assert_eq!(&flash.data[SLOT_B.offset as usize..], image);
    }

    #[test]
    fn a_refused_capsule_leaves_the_slots_and_the_journal_alone() {
        use CapsuleResultStatus::{ErrorAuthFailed, ErrorInvalidImage, ErrorVersionTooLow};
        let good = slot(&key(1), 6, STAGE.load_addr);
        let mut damaged = good.clone();
        // The stage, whose digest is in the signed Root. The envelope is valid.
        let at = damaged.windows(256).position(|w| w == [6; 256]).unwrap();
        damaged[at] ^= 1;
        // The same signed item twice. The item list itself is not signed.
        let mut twice = capsule(&good, &key(1));
        let size = twice.len() as u32 + 8;
        twice[24..28].copy_from_slice(&size.to_le_bytes());
        twice[34..36].copy_from_slice(&2u16.to_le_bytes());
        twice.splice(36..44, [24u64.to_le_bytes(); 2].concat());
        for (what, capsule, expected) in [
            ("other key", capsule(&good, &key(2)), ErrorAuthFailed),
            (
                "slot of another key",
                capsule(&slot(&key(2), 6, STAGE.load_addr), &key(1)),
                ErrorAuthFailed,
            ),
            (
                "stage RO refuses",
                capsule(&slot(&key(1), 6, 0x200_0000), &key(1)),
                ErrorAuthFailed,
            ),
            ("damaged stage", capsule(&damaged, &key(1)), ErrorAuthFailed),
            (
                "older release",
                capsule(&slot(&key(1), 4, STAGE.load_addr), &key(1)),
                ErrorVersionTooLow,
            ),
            ("two items", twice, ErrorInvalidImage),
        ] {
            let (status, flash) = apply(&capsule, None);
            assert_eq!(status, expected, "{what}");
            assert_eq!(phase(&flash), Phase::Stable, "{what}");
            let slots = &flash.data[SLOT_A.offset as usize..];
            assert_eq!(slots[..SLOT_SIZE as usize], slots[SLOT_SIZE as usize..]);
        }
    }

    #[test]
    fn a_slot_that_reads_back_wrong_gets_no_trial() {
        let image = slot(&key(1), 6, STAGE.load_addr);
        let stuck = image.iter().rposition(|&b| b != ERASED_BYTE).unwrap();
        let (status, flash) = apply(
            &capsule(&image, &key(1)),
            Some(SLOT_B.offset as usize + stuck),
        );
        assert_eq!(status, CapsuleResultStatus::ErrorFlashWriteFailed);
        assert_eq!(phase(&flash), Phase::Installing);
    }

    #[test]
    fn a_boot_without_updates_still_locks_the_flash() {
        let flash = Nor {
            data: vec![0; CAPACITY as usize],
            stuck: None,
            locked: false,
        };
        let lock = |flash: &mut Nor| {
            flash.locked = true;
            Ok(())
        };
        let mut update = SlotUpdate::new(
            flash,
            CAPACITY,
            None,
            trust(),
            SlotContract::single(STAGE),
            lock,
            None,
        )
        .unwrap();
        let image = slot(&key(1), 6, STAGE.load_addr);
        let status = apply_capsule(&capsule(&image, &key(1)), &mut update).status;
        assert_eq!(status, CapsuleResultStatus::ErrorUnsupported);
        update.lock_firmware().unwrap();
        assert!(update.flash.locked);
        assert!(update.flash.data.iter().all(|&b| b == 0));
    }

    /// The panic stands for the reset. Nothing may change the flash first.
    fn resets(update: &mut Update, boot: impl FnOnce(&mut Update)) -> bool {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let before = update.flash.data.clone();
        let end = catch_unwind(AssertUnwindSafe(|| boot(update)));
        assert_eq!(update.flash.data, before);
        end.is_err_and(|panic| panic.downcast_ref() == Some(&"full reset"))
    }

    /// The OS left its request in RAM and did a reset that keeps the RAM,
    /// and with it the lock. These are CrabEFI's steps after it stored the
    /// variables.
    #[test]
    fn a_boot_with_the_flash_still_locked_resets_before_it_takes_a_capsule() {
        let capsule = capsule(&slot(&key(1), 6, STAGE.load_addr), &key(1));
        let region = CapsuleRegion {
            base: capsule.as_ptr() as u64,
            size: capsule.len() as u32,
        };
        let mut update = release_5(None, Some(|| panic!("full reset")));
        assert!(resets(&mut update, |update| {
            trial::check(update);
            process_pending_capsules(update, CapsuleDelivery::RuntimeAndDisk(&[region]));
        }));
    }

    /// CrabEFI skips the trial check when it could not store the variables.
    #[test]
    fn a_still_locked_boot_refuses_a_capsule_and_resets_at_the_lock() {
        let capsule = capsule(&slot(&key(1), 6, STAGE.load_addr), &key(1));
        let mut update = release_5(None, Some(|| panic!("full reset")));
        assert!(resets(&mut update, |update| {
            let status = apply_capsule(&capsule, update).status;
            assert_eq!(status, CapsuleResultStatus::ErrorAuthFailed);
            let _ = update.lock_firmware();
        }));
    }
}
