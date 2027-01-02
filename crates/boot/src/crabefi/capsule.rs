//! CrabEFI parses the FMP envelope. An update of the inactive slot and a repair
//! from RO install the same way. The valid root is what commits them.

use core::cell::Cell;
use crabefi::{CapsuleBackend, FirmwareInfo, FirmwareSlots, FmapRegion, StorageError};
use fstart_core::ffs::{Signature, trust::TrustBlock};
use fstart_core::services::{FlashRegion, ServiceError};
use fstart_ffs::capsule::{P384_CERT_TYPE, RW_SLOT, firmware_class};
use fstart_ffs::root::{
    ROOT_SIZE, Root, RootPolicy, StageContract, authenticate_root, verify_digest,
};
use fstart_ffs::slot_state::{self, SECTOR_SIZE, Slot, UpdateContext};
use fstart_log::Level;

struct Verified {
    root_digest: [u8; 32],
    image_digest: [u8; 32],
}

/// The update of this boot. An attempt consumes it, even on an I/O error.
enum Window {
    Ready {
        slot: Slot,
        region: FmapRegion,
        verified: Cell<Option<Verified>>,
    },
    /// Installed, and not yet compared with the image.
    Written { region: FmapRegion },
    /// No update: the running slot is not confirmed, and its peer may be the
    /// only one that is. Or there is no other slot, the platform takes no
    /// capsules, or an install was attempted.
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
pub struct SlotUpdate<F, L, R> {
    flash: F,
    lock: L,
    renew: R,
    boot: Option<UpdateContext>,
    stage: StageContract,
    trust: TrustBlock,
    info: Option<FirmwareInfo>,
    capacity: u32,
    window: Window,
}

impl<F, L, R> SlotUpdate<F, L, R>
where
    F: FlashRegion,
    L: FnMut(&mut F) -> Result<(), ServiceError>,
    R: FnMut(Slot, &[u8; 32]) -> bool,
{
    /// `capacity` ends before the protected RO image. The lock must protect
    /// both slots. It runs on every boot, so a platform makes a writer even
    /// when RO allows no update (`boot` is `None`). `renew` gives the image with
    /// this root all its tries in this slot, and returns whether it has them.
    pub fn new(
        flash: F,
        capacity: u32,
        boot: Option<UpdateContext>,
        trust: TrustBlock,
        stage: StageContract,
        lock: L,
        renew: R,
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
            renew,
            boot,
            trust,
            info,
            stage,
            window,
            capacity,
        })
    }

    /// For a platform that takes no capsules, so that CrabEFI offers none. It
    /// still confirms the running slot and locks the flash.
    #[must_use]
    pub fn without_capsules(self) -> Self {
        Self {
            info: None,
            window: Window::Closed,
            ..self
        }
    }

    fn open(
        boot: &UpdateContext,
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
        let window = match boot.layout.extent(boot.target) {
            Some(extent) if !boot.trial_active => Window::Ready {
                slot: boot.target,
                region: region(RW_SLOT, extent.offset, extent.size),
                verified: Cell::new(None),
            },
            _ => Window::Closed,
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
        // RO never starts it beside the running slot, which is confirmed. From
        // RO there is no such slot.
        if boot.running_slot != Slot::Recovery && root.security_version < boot.running_sec_version {
            fstart_log::log_str(
                Level::Error,
                "slot update: refused, its security version is lower than the running one",
            );
            return None;
        }
        // A valid family signature alone does not make the stage runnable
        // here. Check before the first erase.
        let stage = self.stage.stage(root)?;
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
        // An image from before the marks could never be confirmed. A copy of a
        // marked slot would be confirmed without having booted here.
        if !fstart_ffs::mark::place_is_erased(image) {
            fstart_log::log_str(
                fstart_log::Level::Error,
                "slot update: refused, its confirmation marks are not erased",
            );
            return None;
        }
        Some(*root)
    }

    /// Program `data` at `offset` and compare what the flash then holds.
    fn write(&mut self, offset: u32, data: &[u8]) -> Result<(), ServiceError> {
        self.flash.program(offset, data)?;
        let mut found = [0; SECTOR_SIZE];
        for (at, wanted) in (offset..)
            .step_by(SECTOR_SIZE)
            .zip(data.chunks(SECTOR_SIZE))
        {
            let found = &mut found[..wanted.len()];
            self.flash.read(at, found)?;
            if found != wanted {
                return Err(ServiceError::HardwareError);
            }
        }
        Ok(())
    }

    /// Replace `slot`, which is at `offset`, with `image`. If power fails, the
    /// slot still has all of its old image, or no valid Root: that goes first,
    /// and the new one comes when the rest has read back right and the image has
    /// its tries.
    fn install(
        &mut self,
        slot: Slot,
        offset: u32,
        image: &[u8],
        root_digest: &[u8; 32],
    ) -> Result<(), ServiceError> {
        slot_state::erase_sector_verified(&mut self.flash, offset)?;
        self.flash.erase(
            offset + SECTOR_SIZE as u32,
            (image.len() - SECTOR_SIZE) as u32,
        )?;
        let (root, body) = image.split_at(ROOT_SIZE);
        self.write(offset + ROOT_SIZE as u32, body)?;
        if !(self.renew)(slot, root_digest) {
            fstart_log::log_str(Level::Error, "slot update: CMOS does not count tries");
            return Err(ServiceError::HardwareError);
        }
        self.write(offset, root)
    }
}

impl<F, L, R> CapsuleBackend for SlotUpdate<F, L, R>
where
    F: FlashRegion,
    L: FnMut(&mut F) -> Result<(), ServiceError>,
    R: FnMut(Slot, &[u8; 32]) -> bool,
{
    fn firmware_info(&self) -> Option<&FirmwareInfo> {
        self.info.as_ref()
    }

    fn platform_owns_trial(&self) -> bool {
        true
    }

    fn lock_firmware(&mut self) -> Result<(), StorageError> {
        // Once, and a failed mark must not prevent protection.
        if let Some(boot) = self.boot.take()
            && boot.running_slot != Slot::Recovery
        {
            let (level, what) = match boot.mark(&mut self.flash) {
                Ok(()) if boot.running_slot == Slot::A => (Level::Info, "slot A: confirmed"),
                Ok(()) => (Level::Info, "slot B: confirmed"),
                Err(_) => (Level::Warn, "slot not confirmed: its mark failed"),
            };
            fstart_log::log_str(level, what);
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
        let Window::Ready {
            slot,
            region,
            verified,
        } = &self.window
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
        self.install(slot, region.offset, data, &image.root_digest)
            .map_err(|_| StorageError::IoError)?;
        self.window = Window::Written { region };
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

    /// The slot reads back as written. Its Root is what activates it.
    fn activate_slot(&mut self, _: &FmapRegion) -> Result<(), StorageError> {
        let Window::Written { .. } = &self.window else {
            return Err(StorageError::WriteProtected);
        };
        self.window = Window::Closed;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crabefi::efi::capsule::{CapsuleResultStatus, apply::apply_capsule};
    use fstart_core::ffs::{Compression, FileType, SegmentFlags, SegmentKind, VerificationKey};
    use fstart_ffs::builder::{
        BootRootConfig, FfsImageConfig, InputFile, InputRegion, InputSegment, build_image_with_root,
    };
    use fstart_ffs::root::{BootstrapRole, StageStart};
    use fstart_ffs::slot_state::{ERASED_BYTE, SlotExtent, SlotLayout};
    use p384::ecdsa::{SigningKey, signature::Signer};
    use std::{cmp::Ordering, string::String, vec, vec::Vec};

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

    /// Flash that loses power in its `at`-th write or sector erase, of which
    /// `landed` of `of` parts are done. It may erase a range in any order: here
    /// from the end.
    struct PowerCut {
        nor: Nor,
        operations: usize,
        at: usize,
        landed: usize,
        of: usize,
    }

    impl PowerCut {
        /// How much of an operation on `length` bytes is done.
        fn next(&mut self, length: usize) -> usize {
            let index = self.operations;
            self.operations += 1;
            match index.cmp(&self.at) {
                Ordering::Less => length,
                Ordering::Equal => length * self.landed / self.of,
                Ordering::Greater => 0,
            }
        }
        fn powered(&self) -> Result<(), ServiceError> {
            (self.operations <= self.at)
                .then_some(())
                .ok_or(ServiceError::HardwareError)
        }
    }

    impl FlashRegion for PowerCut {
        fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), ServiceError> {
            self.powered()?;
            self.nor.read(offset, bytes)
        }
        fn program(&mut self, offset: u32, bytes: &[u8]) -> Result<(), ServiceError> {
            let done = self.next(bytes.len());
            self.nor.program(offset, &bytes[..done])?;
            self.powered()
        }
        fn erase(&mut self, offset: u32, length: u32) -> Result<(), ServiceError> {
            for sector in (offset..offset + length).step_by(SECTOR_SIZE).rev() {
                let done = self.next(SECTOR_SIZE);
                self.nor.erase(sector, done as u32)?;
                self.powered()?;
            }
            Ok(())
        }
    }

    /// Flash whose erase leaves the first byte of slot B and reports success.
    struct BadErase(Nor);

    impl FlashRegion for BadErase {
        fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), ServiceError> {
            self.0.read(offset, bytes)
        }
        fn program(&mut self, offset: u32, bytes: &[u8]) -> Result<(), ServiceError> {
            self.0.program(offset, bytes)
        }
        fn erase(&mut self, offset: u32, length: u32) -> Result<(), ServiceError> {
            let left = self.0.data[SLOT_B.offset as usize];
            self.0.erase(offset, length)?;
            self.0.data[SLOT_B.offset as usize] = left;
            Ok(())
        }
    }

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_slice(&[seed; 48]).unwrap()
    }

    fn slot(key: &SigningKey, fw_version: u32, load_addr: u64) -> Vec<u8> {
        slot_of(FAMILY, key, fw_version, load_addr)
    }

    fn slot_of(family: [u8; 16], key: &SigningKey, fw_version: u32, load_addr: u64) -> Vec<u8> {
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
                        data: vec![fw_version as u8; STAGE.capacity as usize],
                        mem_size: None,
                        load_addr,
                        compression: Compression::None,
                        flags: SegmentFlags::CODE,
                    }],
                }],
            )],
        };
        let root = BootRootConfig {
            image_family: family,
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

    fn no_update(_: Slot, _: &[u8; 32]) -> bool {
        unreachable!("no update")
    }

    fn trust() -> TrustBlock {
        let mut trust = TrustBlock::placeholder();
        trust.image_family = FAMILY;
        let point = key(1).verifying_key().to_sec1_point(false);
        trust.keys[0] = VerificationKey::ecdsa_p384(0, point.as_bytes()[1..].try_into().unwrap());
        trust.set_key_count(1);
        trust
    }

    /// Release 5 runs from slot A, and B has it too.
    fn release_5() -> (Vec<u8>, UpdateContext) {
        let running = slot(&key(1), 5, STAGE.load_addr);
        let digest = fstart_crypto::hash_sha256(&running[..ROOT_SIZE]);
        let mut data = vec![ERASED_BYTE; CAPACITY as usize];
        for extent in [SLOT_A, SLOT_B] {
            data[extent.offset as usize..][..SLOT_SIZE as usize].copy_from_slice(&running);
        }
        let boot = UpdateContext {
            layout: SlotLayout::RoAB {
                slot_a: SLOT_A,
                slot_b: SLOT_B,
            },
            running_slot: Slot::A,
            target: Slot::B,
            running_fw_version: 5,
            running_sec_version: 0,
            running_root_digest: digest,
            effective_floor: 0,
            trial_active: false,
        };
        (data, boot)
    }

    /// The images that got their tries, and whether CMOS counts.
    type Tries = (Vec<(Slot, [u8; 32])>, bool);

    /// CrabEFI applies `capsule` on the flash `chip` makes of [`release_5`],
    /// and locks.
    fn apply_as<F: FlashRegion>(
        boot: impl FnOnce(UpdateContext) -> UpdateContext,
        capsule: &[u8],
        chip: impl FnOnce(Vec<u8>) -> F,
        lock: fn(&mut F),
        (renewed, counts): &mut Tries,
    ) -> (CapsuleResultStatus, F) {
        let (data, running) = release_5();
        let trust = trust();
        let lock = |flash: &mut F| {
            lock(flash);
            Ok(())
        };
        let renew = |slot, digest: &[u8; 32]| {
            renewed.push((slot, *digest));
            *counts
        };
        let boot = Some(boot(running));
        let mut update =
            SlotUpdate::new(chip(data), CAPACITY, boot, trust, STAGE, lock, renew).unwrap();
        let status = apply_capsule(capsule, &mut update).status;
        update.lock_firmware().unwrap();
        (status, update.flash)
    }

    fn apply_on<F: FlashRegion>(
        capsule: &[u8],
        chip: impl FnOnce(Vec<u8>) -> F,
        lock: fn(&mut F),
    ) -> (CapsuleResultStatus, F) {
        apply_as(|boot| boot, capsule, chip, lock, &mut (Vec::new(), true))
    }

    fn chip(stuck: Option<usize>) -> impl FnOnce(Vec<u8>) -> Nor {
        move |data| Nor {
            data,
            stuck,
            locked: false,
        }
    }

    fn apply(capsule: &[u8], stuck: Option<usize>) -> (CapsuleResultStatus, Nor) {
        let (status, flash) = apply_on(capsule, chip(stuck), |flash| flash.locked = true);
        assert!(flash.locked);
        assert!(before_slots(&flash).iter().all(|&byte| byte == ERASED_BYTE));
        (status, flash)
    }

    /// What lies before the slots belongs to others, as the variable store.
    fn before_slots(flash: &Nor) -> &[u8] {
        &flash.data[..SLOT_A.offset as usize]
    }

    /// The release in slot B, if it has a valid Root. RO starts nothing else.
    fn release_in_b(flash: &Nor) -> Option<u32> {
        let slot = &flash.data[SLOT_B.offset as usize..];
        let trust = trust();
        let policy = RootPolicy {
            image_family: FAMILY,
            minimum_security_version: 0,
            image_size: SLOT_SIZE.into(),
            max_directory_size: fstart_ffs::root::MAX_DIRECTORY_SIZE,
            keys: trust.valid_keys(),
        };
        let root = authenticate_root(&policy, &slot[..ROOT_SIZE]).ok()?;
        Some(root.root().fw_version)
    }

    #[test]
    fn without_capsules_only_the_mark_is_written() {
        use fstart_ffs::mark::{self, MARK_SIZE, MARKS_OFFSET, MARKS_SIZE};
        let image = capsule(&slot(&key(1), 6, STAGE.load_addr), &key(1));
        let (mut data, boot) = release_5();
        // Something before the slots.
        data[0] = 0;
        let whole = Some(1);
        // The running slot, its trial, whether a byte of its mark does not
        // program, and the counter of the mark it gets.
        for (running_slot, trial_active, stuck, counter) in [
            (Slot::A, false, false, whole),
            (Slot::B, false, false, whole),
            (Slot::B, true, false, whole),
            (Slot::A, false, true, None),
            (Slot::Recovery, false, false, None),
        ] {
            let case = (running_slot, trial_active, stuck);
            let boot = UpdateContext {
                running_slot,
                trial_active,
                ..boot
            };
            let extent = boot.layout.extent(running_slot).unwrap_or(SLOT_A);
            let place = extent.offset as usize + MARKS_OFFSET;
            let flash = Nor {
                data: data.clone(),
                stuck: stuck.then_some(place),
                locked: false,
            };
            let lock = |flash: &mut Nor| {
                flash.locked = true;
                Ok(())
            };
            let mut update =
                SlotUpdate::new(flash, CAPACITY, Some(boot), trust(), STAGE, lock, no_update)
                    .unwrap();
            assert!(update.firmware_info().is_some());
            update = update.without_capsules();
            assert!(update.firmware_info().is_none());
            let status = apply_capsule(&image, &mut update).status;
            assert_eq!(status, CapsuleResultStatus::ErrorUnsupported);
            assert_eq!(update.flash.data, data);

            // A mark that fails does not keep the flash open.
            update.lock_firmware().unwrap();
            assert!(update.flash.locked, "{case:?}");
            let mut flash = update.flash.data.clone();
            let marks = flash[place..][..MARKS_SIZE].try_into().unwrap();
            let found = mark::counter(marks, &boot.running_root_digest);
            assert_eq!(found, counter, "{case:?}");
            flash[place..][..MARK_SIZE].fill(ERASED_BYTE);
            assert_eq!(flash, data, "written beside the mark: {case:?}");

            let once = update.flash.data.clone();
            update.lock_firmware().unwrap();
            assert_eq!(update.flash.data, once, "written again: {case:?}");
        }
    }

    #[test]
    fn a_signed_release_goes_to_the_other_slot_and_has_its_tries() {
        let image = slot(&key(1), 6, STAGE.load_addr);
        let digest = fstart_crypto::hash_sha256(&image[..ROOT_SIZE]);
        let update = capsule(&image, &key(1));
        let mut tries = (Vec::new(), true);
        let (status, flash) = apply_as(|boot| boot, &update, chip(None), |_| (), &mut tries);
        assert_eq!(status, CapsuleResultStatus::Success);
        // RO's rules do the rest: it is newer, and not confirmed.
        assert_eq!(&flash.data[SLOT_B.offset as usize..], image);
        assert_eq!(tries.0, [(Slot::B, digest)]);

        // RO could never start it.
        let mut tries = (Vec::new(), false);
        let (status, flash) = apply_as(|boot| boot, &update, chip(None), |_| (), &mut tries);
        assert_eq!(status, CapsuleResultStatus::ErrorFlashWriteFailed);
        assert_eq!(release_in_b(&flash), None);
    }

    /// The other slot may be the only one that is confirmed.
    #[test]
    fn nothing_is_installed_during_a_trial() {
        let update = capsule(&slot(&key(1), 6, STAGE.load_addr), &key(1));
        let trial = |boot| UpdateContext {
            trial_active: true,
            ..boot
        };
        let mut tries = (Vec::new(), true);
        let (status, flash) = apply_as(trial, &update, chip(None), |_| (), &mut tries);
        assert_eq!(status, CapsuleResultStatus::ErrorAuthFailed);
        assert_eq!(release_in_b(&flash), Some(5));
        assert!(tries.0.is_empty());
    }

    /// A release from before the last change of the handoff has another family,
    /// and its slot can be a sector shorter.
    #[test]
    fn a_release_for_other_slots_is_refused() {
        let other = slot_of(*b"CAPSULE-TEST-OLD", &key(1), 6, STAGE.load_addr);
        let mut short = slot(&key(1), 6, STAGE.load_addr);
        assert!(
            short[SLOT_SIZE as usize - SECTOR_SIZE..]
                .iter()
                .all(|&b| b == ERASED_BYTE)
        );
        short.truncate(SLOT_SIZE as usize - SECTOR_SIZE);
        let mut long = slot(&key(1), 6, STAGE.load_addr);
        long.resize(SLOT_SIZE as usize + SECTOR_SIZE, ERASED_BYTE);
        for (what, image) in [("family", other), ("short", short), ("long", long)] {
            for running_slot in [Slot::A, Slot::Recovery] {
                let from = |boot| UpdateContext {
                    running_slot,
                    ..boot
                };
                let mut tries = (Vec::new(), true);
                let update = capsule(&image, &key(1));
                let (status, flash) = apply_as(from, &update, chip(None), |_| (), &mut tries);
                assert_ne!(status, CapsuleResultStatus::Success, "{what}");
                let (before, _) = release_5();
                let b = SLOT_B.offset as usize..;
                assert_eq!(flash.data[b.clone()], before[b], "{what}");
                assert!(tries.0.is_empty(), "{what}");
            }
        }
    }

    /// RO would call it older than the running one and never start it.
    #[test]
    fn a_release_with_a_lower_security_version_is_refused() {
        // Release 6 has security version 0.
        let image = slot(&key(1), 6, STAGE.load_addr);
        let update = capsule(&image, &key(1));
        for (running_slot, installs) in [(Slot::A, false), (Slot::Recovery, true)] {
            let secure = |boot| UpdateContext {
                running_slot,
                running_sec_version: 1,
                ..boot
            };
            let mut tries = (Vec::new(), true);
            let (status, flash) = apply_as(secure, &update, chip(None), |_| (), &mut tries);
            let slot_b = &flash.data[SLOT_B.offset as usize..];
            if installs {
                assert_eq!(status, CapsuleResultStatus::Success);
                assert_eq!(slot_b, image);
            } else {
                assert_eq!(status, CapsuleResultStatus::ErrorAuthFailed);
                let (before, _) = release_5();
                assert_eq!(slot_b, &before[SLOT_B.offset as usize..]);
            }
            assert_eq!(tries.0.len(), usize::from(installs));
        }
    }

    #[test]
    fn ro_repairs_the_slot_it_chose() {
        let image = slot(&key(1), 6, STAGE.load_addr);
        let update = capsule(&image, &key(1));
        for (target, extent) in [(Slot::A, SLOT_A), (Slot::B, SLOT_B)] {
            let recovery = |boot| UpdateContext {
                running_slot: Slot::Recovery,
                target,
                ..boot
            };
            let mut tries = (Vec::new(), true);
            let (status, flash) = apply_as(recovery, &update, chip(None), |_| (), &mut tries);
            assert_eq!(status, CapsuleResultStatus::Success);
            let (mut expected, _) = release_5();
            expected[extent.offset as usize..][..image.len()].copy_from_slice(&image);
            assert_eq!(flash.data, expected);
            assert_eq!(tries.0[0].0, target);
        }
    }

    #[test]
    fn a_refused_capsule_leaves_the_slots_alone() {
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
        // Builds before the confirmation marks filled the first sector up.
        let mut before_marks = good.clone();
        before_marks[ROOT_SIZE..SECTOR_SIZE].fill(0);
        let mut confirmed = Nor {
            data: good.clone(),
            stuck: None,
            locked: false,
        };
        let digest = fstart_crypto::hash_sha256(&good[..ROOT_SIZE]);
        let whole = SlotExtent {
            offset: 0,
            size: SLOT_SIZE,
        };
        fstart_ffs::mark::confirm(&mut confirmed, whole, &digest, None).unwrap();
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
                "no place for a mark",
                capsule(&before_marks, &key(1)),
                ErrorAuthFailed,
            ),
            (
                "confirmed elsewhere",
                capsule(&confirmed.data, &key(1)),
                ErrorAuthFailed,
            ),
            (
                "older release",
                capsule(&slot(&key(1), 4, STAGE.load_addr), &key(1)),
                ErrorVersionTooLow,
            ),
            ("two items", twice, ErrorInvalidImage),
        ] {
            let (status, flash) = apply(&capsule, None);
            assert_eq!(status, expected, "{what}");
            let (a, b) = flash.data[SLOT_A.offset as usize..].split_at(SLOT_SIZE as usize);
            assert_eq!(b, slot(&key(1), 5, STAGE.load_addr), "{what}");
            // The boot confirms the running slot all the same.
            let mut marked = b.to_vec();
            fstart_ffs::mark::mark_new_flash(&mut marked);
            assert_eq!(a, marked, "{what}");
        }
    }

    #[test]
    fn a_slot_that_reads_back_wrong_does_not_start() {
        let image = slot(&key(1), 6, STAGE.load_addr);
        let update = capsule(&image, &key(1));
        let written = |&at: &usize| image[at] != ERASED_BYTE;
        let first = (ROOT_SIZE..image.len()).find(written).unwrap();
        let last = (0..image.len()).rfind(written).unwrap();
        for stuck in [0, first, last] {
            let (status, flash) = apply(&update, Some(SLOT_B.offset as usize + stuck));
            assert_eq!(status, CapsuleResultStatus::ErrorFlashWriteFailed);
            assert_eq!(release_in_b(&flash), None);
            // With a bad body the Root is not even written.
            let root = &flash.data[SLOT_B.offset as usize..][..ROOT_SIZE];
            assert!(stuck < ROOT_SIZE || root.iter().all(|&b| b == ERASED_BYTE));
        }
    }

    #[test]
    fn a_first_sector_that_does_not_erase_ends_the_update() {
        let old = slot(&key(1), 5, STAGE.load_addr);
        let update = capsule(&slot(&key(1), 6, STAGE.load_addr), &key(1));
        let chip = |data| {
            BadErase(Nor {
                data,
                stuck: None,
                locked: false,
            })
        };
        let (status, BadErase(flash)) = apply_on(&update, chip, |_| ());
        assert_eq!(status, CapsuleResultStatus::ErrorFlashWriteFailed);
        let (first, rest) = flash.data[SLOT_B.offset as usize..].split_at(SECTOR_SIZE);
        assert_eq!(first[0], old[0]);
        assert!(first[1..].iter().all(|&byte| byte == ERASED_BYTE));
        assert_eq!(rest, &old[SECTOR_SIZE..]);
    }

    #[test]
    fn after_a_power_cut_a_slot_with_a_valid_root_is_whole() {
        let old = slot(&key(1), 5, STAGE.load_addr);
        let new = slot(&key(1), 6, STAGE.load_addr);
        let update = capsule(&new, &key(1));
        let run = |at, landed| {
            let mut tries = (Vec::new(), true);
            let chip = |data| PowerCut {
                nor: Nor {
                    data,
                    stuck: None,
                    locked: false,
                },
                operations: 0,
                at,
                landed,
                of: 1000,
            };
            let (status, flash) = apply_as(|boot| boot, &update, chip, |_| (), &mut tries);
            (status, flash, !tries.0.is_empty())
        };
        let (status, flash, _) = run(usize::MAX, 0);
        assert_eq!(status, CapsuleResultStatus::Success);
        assert_eq!(release_in_b(&flash.nor), Some(6));

        for at in 0..flash.operations {
            for landed in [0, 1, 500, 999] {
                let (_, PowerCut { nor, .. }, has_tries) = run(at, landed);
                let slot = &nor.data[SLOT_B.offset as usize..];
                match release_in_b(&nor) {
                    None => {}
                    Some(5) => assert!(slot == old, "cut {at}, {landed}"),
                    Some(_) => assert!(slot == new && has_tries, "cut {at}, {landed}"),
                }
            }
        }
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
        let mut update =
            SlotUpdate::new(flash, CAPACITY, None, trust(), STAGE, lock, no_update).unwrap();
        let image = slot(&key(1), 6, STAGE.load_addr);
        let status = apply_capsule(&capsule(&image, &key(1)), &mut update).status;
        assert_eq!(status, CapsuleResultStatus::ErrorUnsupported);
        update.lock_firmware().unwrap();
        assert!(update.flash.locked);
        assert!(update.flash.data.iter().all(|&b| b == 0));
    }
}
