#![cfg(feature = "std")]
//! The confirmation marks in slots the image builder made.
use fstart_core::ffs::{
    Compression, FileType, RegionContent, SegmentFlags, SegmentKind, Signature, VerificationKey,
};
use fstart_core::services::{FlashRegion, ServiceError};
use fstart_ffs::mark::{MARK_SIZE, MARKS_OFFSET, MARKS_SIZE, confirm, counter};
use fstart_ffs::slot_state::{ERASED_BYTE, SECTOR_SIZE, SlotExtent, crc32c};
use fstart_ffs::{FfsReader, builder::*, root::*};
use p384::ecdsa::{SigningKey, signature::Signer};

const SLOT_SIZE: u32 = 0x4000;
const A: SlotExtent = slot(0);
const B: SlotExtent = slot(SLOT_SIZE);
const fn slot(offset: u32) -> SlotExtent {
    SlotExtent {
        offset,
        size: SLOT_SIZE,
    }
}

/// NOR flash that loses power after `budget` more programmed bytes, and takes
/// each byte once.
#[derive(Clone)]
struct Nor {
    data: Vec<u8>,
    budget: usize,
}

impl FlashRegion for Nor {
    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), ServiceError> {
        bytes.copy_from_slice(&self.data[offset as usize..][..bytes.len()]);
        Ok(())
    }
    fn program(&mut self, offset: u32, bytes: &[u8]) -> Result<(), ServiceError> {
        for (at, byte) in (offset as usize..).zip(bytes) {
            self.budget = self.budget.checked_sub(1).ok_or(ServiceError::IoError)?;
            assert_eq!(self.data[at], ERASED_BYTE, "{at:#x} programmed twice");
            self.data[at] = *byte;
        }
        Ok(())
    }
    fn erase(&mut self, _: u32, _: u32) -> Result<(), ServiceError> {
        panic!("a mark needs no erase");
    }
}

impl Nor {
    fn digest(&self, slot: SlotExtent) -> [u8; 32] {
        fstart_crypto::hash_sha256(&self.data[slot.offset as usize..][..ROOT_SIZE])
    }
    fn marks(&mut self, slot: SlotExtent) -> &mut [u8; MARKS_SIZE] {
        let at = slot.offset as usize + MARKS_OFFSET;
        (&mut self.data[at..at + MARKS_SIZE]).try_into().unwrap()
    }
    fn counter(&mut self, slot: SlotExtent) -> Option<u32> {
        let digest = self.digest(slot);
        counter(self.marks(slot), &digest)
    }
    fn confirm(&mut self, slot: SlotExtent, peer: SlotExtent) -> Result<(), ServiceError> {
        let digest = self.digest(slot);
        confirm(self, slot, &digest, Some(peer))
    }
    /// Confirm `slot` with power for `cut` bytes only.
    fn tear(&mut self, slot: SlotExtent, peer: SlotExtent, cut: usize) {
        self.budget = cut;
        assert!(self.confirm(slot, peer).is_err());
        assert_eq!(self.counter(slot), None, "after {cut} bytes");
        self.budget = usize::MAX;
    }
    fn erase_slot(&mut self, slot: SlotExtent) {
        self.data[slot.offset as usize..][..slot.size as usize].fill(ERASED_BYTE);
    }
}

/// Give a whole `mark` another counter, as later updates would, and bytes in
/// `reserved`, as later firmware may.
fn recount(mark: &mut [u8], counter: u32) {
    mark[32..36].copy_from_slice(&counter.to_le_bytes());
    mark[36..44].fill(0x5a);
    let crc = crc32c(&mark[..44]);
    mark[44..48].copy_from_slice(&crc.to_le_bytes());
}

fn release(fw_version: u32) -> (FfsImage, VerificationKey) {
    let signer = SigningKey::from_slice(&[0x31; 48]).unwrap();
    let point = signer.verifying_key().to_sec1_point(false);
    let key = VerificationKey::ecdsa_p384(0, point.as_bytes()[1..].try_into().unwrap());
    let file = InputFile {
        name: "main".into(),
        file_type: FileType::StageCode,
        segments: vec![InputSegment {
            name: ".flat".into(),
            kind: SegmentKind::Code,
            data: vec![fw_version as u8; 5000],
            mem_size: None,
            load_addr: 0x8000_0000,
            compression: Compression::None,
            flags: SegmentFlags::CODE,
        }],
    };
    let config = FfsImageConfig {
        keys: vec![key],
        regions: vec![InputRegion::container("ro", vec![file])],
    };
    let root = BootRootConfig {
        fw_version,
        bootstrap: vec![("main".into(), BootstrapRole::Mainstage)],
        root_at_start: true,
        ..Default::default()
    };
    let sign = |bytes: &[u8]| {
        let signature: p384::ecdsa::Signature = signer.sign(bytes);
        Ok(Signature::ecdsa_p384(0, signature.to_bytes().into()))
    };
    (build_image_with_root(&config, &root, &sign).unwrap(), key)
}

/// Release 1 in slot A and release 2 in slot B.
fn flash() -> Nor {
    let mut data = vec![ERASED_BYTE; 2 * SLOT_SIZE as usize];
    for (slot, version) in [(A, 1), (B, 2)] {
        let image = release(version).0.image;
        data[slot.offset as usize..][..image.len()].copy_from_slice(&image);
    }
    let budget = usize::MAX;
    Nor { data, budget }
}

#[test]
fn a_mark_changes_nothing_that_is_signed_or_hashed() {
    let (built, key) = release(1);
    assert!(
        built.image[ROOT_SIZE..SECTOR_SIZE]
            .iter()
            .all(|&b| b == ERASED_BYTE)
    );
    let mut image = built.image;
    image[MARKS_OFFSET..][..MARKS_SIZE].fill(0);

    let policy = RootPolicy {
        image_family: [0; 16],
        minimum_security_version: 0,
        image_size: image.len() as u64,
        max_directory_size: MAX_DIRECTORY_SIZE,
        keys: &[key],
    };
    let root = authenticate_root(&policy, &image[..ROOT_SIZE]).unwrap();
    let bytes = |offset: u64, size: u64| &image[offset as usize..][..size as usize];
    let stage = root.descriptors()[0].unwrap();
    verify_digest(bytes(stage.offset, stage.stored_size), &stage.stored_digest).unwrap();
    let directory = root.directory();
    let stored = bytes(directory.offset, directory.size);
    directory.verify_bytes(stored).unwrap();

    let reader = FfsReader::new(&image);
    let locator = reader.read_anchor(built.anchor_offset).unwrap();
    let manifest = reader.read_manifest(&locator).unwrap();
    for region in &manifest.regions {
        assert!(region.offset as usize >= SECTOR_SIZE);
        let RegionContent::Container { children } = &region.content else {
            panic!("no raw region");
        };
        for file in children {
            reader.verify_entry_digests(file, region).unwrap();
        }
    }
}

#[test]
fn the_slot_confirmed_last_has_the_higher_counter() {
    let mut flash = flash();
    assert_eq!((flash.counter(A), flash.counter(B)), (None, None));
    flash.confirm(A, B).unwrap();
    assert_eq!((flash.counter(A), flash.counter(B)), (Some(1), None));
    flash.confirm(B, A).unwrap();
    assert_eq!((flash.counter(A), flash.counter(B)), (Some(1), Some(2)));

    // A second boot writes nothing, and each mark is for its own root only.
    flash.budget = 0;
    flash.confirm(A, B).unwrap();
    let other = flash.digest(B);
    assert_eq!(counter(flash.marks(A), &other), None);
    for byte in 0..MARK_SIZE {
        flash.marks(A)[byte] ^= 1;
        assert_eq!(flash.counter(A), None, "byte {byte}");
        flash.marks(A)[byte] ^= 1;
    }
}

/// Whatever happens to the peer between a cut and the next boot, that boot
/// confirms the slot, as the last one.
#[test]
fn a_cut_leaves_no_mark_and_the_next_boot_writes_a_whole_one() {
    let unmarked = flash();
    let mut marked = flash();
    marked.confirm(B, A).unwrap();
    recount(&mut marked.marks(B)[..MARK_SIZE], 5);

    for (start, before) in [(&unmarked, None), (&marked, Some(5))] {
        for cut in 0..MARK_SIZE {
            let mut torn = start.clone();
            torn.tear(A, B, cut);

            let mut unchanged = torn.clone();
            unchanged.confirm(A, B).unwrap();
            assert_eq!(unchanged.counter(A), Some(before.unwrap_or(0) + 1));

            let mut confirmed = torn.clone();
            confirmed.confirm(B, A).unwrap();
            assert_eq!(confirmed.counter(B), before.or(Some(1)));
            confirmed.confirm(A, B).unwrap();
            assert_eq!(confirmed.counter(A), Some(before.unwrap_or(1) + 1));

            let mut erased = torn;
            erased.erase_slot(B);
            erased.confirm(A, B).unwrap();
            assert_eq!(erased.counter(A), Some(1));
        }
    }
}

#[test]
fn after_as_many_cuts_as_there_are_marks_the_slot_needs_an_erase() {
    let mut flash = flash();
    for cut in [1, 47, 48, 63] {
        flash.tear(A, B, cut);
    }
    let before = flash.data.clone();
    assert_eq!(flash.confirm(A, B), Err(ServiceError::HardwareError));
    assert!(flash.data == before);
}

#[test]
fn the_highest_whole_mark_counts() {
    let mut flash = flash();
    flash.confirm(A, B).unwrap();
    let marks = flash.marks(A);
    marks.copy_within(..MARK_SIZE, 2 * MARK_SIZE);
    recount(&mut marks[2 * MARK_SIZE..][..MARK_SIZE], 7);
    assert_eq!(flash.counter(A), Some(7));
    flash.confirm(B, A).unwrap();
    assert_eq!(flash.counter(B), Some(8));
    // The first one is left if the other is damaged.
    flash.marks(A)[2 * MARK_SIZE] ^= 1;
    assert_eq!(flash.counter(A), Some(1));
}

#[test]
fn a_counter_at_its_maximum_is_an_error() {
    let mut flash = flash();
    flash.confirm(A, B).unwrap();
    recount(&mut flash.marks(A)[..MARK_SIZE], u32::MAX);
    assert_eq!(flash.counter(A), Some(u32::MAX));
    assert_eq!(flash.confirm(B, A), Err(ServiceError::InvalidParam));
    assert!(flash.marks(B).iter().all(|&byte| byte == ERASED_BYTE));
}
