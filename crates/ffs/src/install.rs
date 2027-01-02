// SPDX-License-Identifier: MIT OR Apache-2.0
//! A signed slot update, whether delivered by capsule or directly from Linux.
//! Only the final write of the authenticated root makes the slot bootable.

use crate::root::{
    MAX_DIRECTORY_SIZE, ROOT_SIZE, RootError, RootPolicy, SlotContract, authenticate_root,
    verify_digest,
};
use crate::slot_state::{SECTOR_SIZE, Slot, SlotExtent, UpdateContext, erase_sector_verified};
use fstart_core::ffs::trust::TrustBlock;
use fstart_core::services::{FlashRegion, ServiceError};
use fstart_crypto::hash_sha256;

/// The signed release and the key that must also sign a capsule envelope.
pub struct Verified {
    fw_version: u32,
    minimum: u32,
    key_id: u32,
    install: Install,
}

/// One replacement, bound to the exact image even across separate capsule
/// verification and write callbacks.
pub struct Install {
    slot: Slot,
    extent: SlotExtent,
    digest: [u8; 32],
}

impl Verified {
    /// `capacity`, `boot`, `trust` and `contract` come from the running
    /// firmware, never the incoming image. `capacity` excludes RO.
    pub fn authenticate(
        boot: &UpdateContext,
        capacity: u32,
        trust: &TrustBlock,
        contract: &SlotContract,
        image: &[u8],
    ) -> Result<Self, RootError> {
        Self::authenticate_with(boot, capacity, trust, contract, image, |_, _, _| Ok(()))
    }

    /// Authenticate a slot image and run `check_in_place(name, offset, bytes)`
    /// on each authenticated in-place FSP asset (`"fsp-m"`, `"fsp-s"`) present
    /// in the slot directory so both CrabEFI and the Linux updater enforce
    /// destination-address admission identically.
    pub fn authenticate_with(
        boot: &UpdateContext,
        capacity: u32,
        trust: &TrustBlock,
        contract: &SlotContract,
        image: &[u8],
        mut check_in_place: impl FnMut(&str, u64, &[u8]) -> Result<(), RootError>,
    ) -> Result<Self, RootError> {
        boot.layout
            .validate(capacity)
            .map_err(|_| RootError::OutOfBounds)?;
        let extent = boot.destination().ok_or(RootError::PolicyRejected)?;
        if image.len() != extent.size as usize {
            return Err(RootError::OutOfBounds);
        }
        // RO never starts an older trial beside the confirmed release. A
        // recovery boot has no running RW release to compare against.
        let mut floor = boot
            .effective_floor
            .max(trust.minimum_security_version.get());
        if boot.running_slot != Slot::Recovery {
            floor = floor.max(boot.running_sec_version);
        }
        let policy = RootPolicy {
            image_family: trust.image_family,
            minimum_security_version: floor,
            image_size: extent.size.into(),
            max_directory_size: MAX_DIRECTORY_SIZE,
            keys: trust.valid_keys(),
        };
        let auth = authenticate_root(&policy, &image[..ROOT_SIZE])?;
        let root = auth.root();
        // authenticate_root bounded each range by this exact buffer.
        let bytes = |offset: u64, size: u64| &image[offset as usize..][..size as usize];
        contract
            .admit(root, |stage| {
                verify_digest(bytes(stage.offset, stage.stored_size), &stage.stored_digest).is_ok()
            })
            .ok_or(RootError::PolicyRejected)?;
        let dir = auth.directory();
        let directory = bytes(dir.offset, dir.size);
        dir.verify_bytes(directory)?;
        // Verify slot-local in-place FSP assets in both no_std (CrabEFI) and
        // std (Linux CLI) installers so a mis-addressed or corrupted component
        // is rejected before writing flash.
        let view = crate::DirectoryView::parse(directory).map_err(|_| RootError::InvalidFormat)?;
        for name in ["fsp-m", "fsp-s"] {
            let (offset, size, digest) = match view.in_place_data_file(name) {
                Ok(found) => found,
                Err(crate::ReaderError::FileNotFound) => continue,
                Err(_) => return Err(RootError::InvalidFormat),
            };
            let start = usize::try_from(offset).map_err(|_| RootError::OutOfBounds)?;
            let end = start
                .checked_add(usize::try_from(size).map_err(|_| RootError::OutOfBounds)?)
                .ok_or(RootError::OutOfBounds)?;
            let asset = image.get(start..end).ok_or(RootError::OutOfBounds)?;
            verify_digest(asset, &digest)?;
            check_in_place(name, offset, asset)?;
        }
        // Unlike a capsule, the standalone image has no outer signature
        // covering later files such as the OS payload.
        #[cfg(feature = "std")]
        verify_files(image, directory)?;
        // A copy of a marked slot would be confirmed without booting here.
        if !crate::mark::place_is_erased(image) {
            return Err(RootError::PolicyRejected);
        }
        Ok(Self {
            fw_version: root.fw_version,
            minimum: boot.running_fw_version,
            key_id: root.key_id,
            install: Install {
                slot: boot.target,
                extent,
                digest: hash_sha256(image),
            },
        })
    }

    pub fn fw_version(&self) -> u32 {
        self.fw_version
    }

    pub fn key_id(&self) -> u32 {
        self.key_id
    }

    /// Keep a signed downgrade distinct from a bad signature: FMP reports
    /// VersionTooLow for the former. Neither may reach flash.
    pub fn authorize(self) -> Option<Install> {
        (self.fw_version >= self.minimum).then_some(self.install)
    }
}

#[cfg(feature = "std")]
fn verify_files(image: &[u8], directory: &[u8]) -> Result<(), RootError> {
    use fstart_core::ffs::{EntryContent, RegionContent};

    let reader = crate::FfsReader::new(image);
    let manifest = crate::DirectoryView::parse(directory)
        .and_then(|view| view.to_owned_manifest())
        .map_err(|_| RootError::InvalidFormat)?;
    for region in &manifest.regions {
        let RegionContent::Container { children } = &region.content else {
            continue;
        };
        for entry in children {
            let EntryContent::File { segments, .. } = &entry.content else {
                continue;
            };
            for segment in segments.iter().filter(|s| s.stored_size != 0) {
                let stored = reader
                    .read_segment_data(segment, region, entry)
                    .map_err(|_| RootError::OutOfBounds)?;
                verify_digest(stored, &segment.stored_digest)?;
            }
        }
    }
    Ok(())
}

impl Install {
    /// The flash uses the offsets in RO's layout. Give the new image all
    /// its tries while there is still no valid root, then commit it.
    pub fn write(
        self,
        flash: &mut impl FlashRegion,
        image: &[u8],
        renew: impl FnOnce(Slot, &[u8; 32]) -> bool,
    ) -> Result<(), ServiceError> {
        if image.len() != self.extent.size as usize || hash_sha256(image) != self.digest {
            return Err(ServiceError::InvalidParam);
        }
        let SlotExtent { offset, size } = self.extent;
        erase_sector_verified(flash, offset)?;
        if size > SECTOR_SIZE as u32 {
            flash.erase(offset + SECTOR_SIZE as u32, size - SECTOR_SIZE as u32)?;
        }
        let (root, body) = image.split_at(ROOT_SIZE);
        program_verified(flash, offset + ROOT_SIZE as u32, body)?;
        if !renew(self.slot, &hash_sha256(root)) {
            return Err(ServiceError::HardwareError);
        }
        program_verified(flash, offset, root)
    }
}

fn program_verified(
    flash: &mut impl FlashRegion,
    mut offset: u32,
    mut data: &[u8],
) -> Result<(), ServiceError> {
    let mut found = [0; SECTOR_SIZE];
    // The body starts partway through the root sector. Neither a controller's
    // own readback nor our independent comparison may cross a sector boundary.
    while !data.is_empty() {
        let room = SECTOR_SIZE - offset as usize % SECTOR_SIZE;
        let (wanted, rest) = data.split_at(data.len().min(room));
        let found = &mut found[..wanted.len()];
        flash.program(offset, wanted)?;
        flash.read(offset, found)?;
        if found != wanted {
            return Err(ServiceError::HardwareError);
        }
        offset += wanted.len() as u32;
        data = rest;
    }
    Ok(())
}
