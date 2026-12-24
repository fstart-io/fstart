//! CrabEFI parses the FMP envelope. Both an inactive slot and a recovery
//! repair use the same fstart transaction: install, read back, commit a trial.

use core::cell::Cell;
use crabefi::{CapsuleBackend, FirmwareInfo, FirmwareSlots, FmapRegion, StorageError};
use fstart_core::ffs::{Signature, trust::TrustBlock};
use fstart_core::services::{FlashRegion, ServiceError};
use fstart_ffs::capsule::{P384_CERT_TYPE, RW_SLOT, firmware_class};
use fstart_ffs::root::{
    ROOT_SIZE, Root, RootPolicy, StageContract, authenticate_root, verify_digest,
};
use fstart_ffs::slot_state::{self, Slot, TrialConfirm};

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
    stage: StageContract,
    trust: TrustBlock,
    info: Option<FirmwareInfo>,
    capacity: u32,
    window: Window,
}

impl<F: FlashRegion, L: FnMut(&mut F) -> Result<(), ServiceError>> SlotUpdate<F, L> {
    /// `capacity` ends before the protected RO image. The lock must protect
    /// the journal and both slots. It runs on every boot, so a platform makes
    /// a writer even when RO allows no update (`boot` is `None`).
    pub fn new(
        flash: F,
        capacity: u32,
        boot: Option<TrialConfirm>,
        trust: TrustBlock,
        stage: StageContract,
        lock: L,
    ) -> Result<Self, StorageError> {
        let (info, window) = match &boot {
            Some(boot) => {
                let (info, window) = Self::open(boot, capacity, &trust)?;
                (Some(info), window)
            }
            None => (None, Window::Closed),
        };
        Ok(Self {
            flash,
            lock,
            boot,
            trust,
            info,
            stage,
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
        // A valid family signature alone does not make the stage runnable
        // here. Check before the first erase.
        let stage = self.stage.mainstage(root)?;
        let bytes = |offset: u64, size: u64| {
            image
                .get(usize::try_from(offset).ok()?..)?
                .get(..usize::try_from(size).ok()?)
        };
        verify_digest(
            bytes(stage.offset, stage.stored_size)?,
            &stage.stored_digest,
        )
        .ok()?;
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

    fn platform_owns_trial(&self) -> bool {
        true
    }

    fn lock_firmware(&mut self) -> Result<(), StorageError> {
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
        // Leave the Root erased until the body is complete.
        self.flash
            .program(region.offset + ROOT_SIZE as u32, &data[ROOT_SIZE..])
            .map_err(|_| StorageError::IoError)?;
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
