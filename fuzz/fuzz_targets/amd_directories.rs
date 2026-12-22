//! PSP and BIOS directories, combo tables and microcode of a donor image:
//! reading them never panics, and every entry's data lies inside the image.
//! The directory at offset 0 gets a valid checksum, so the fuzzer reaches
//! the entries instead of stopping at the Fletcher sum.
#![no_main]

use fstart_amdfw_format::directory::{
    BiosEntry, Combo, Directory, Entry, Level, Levels, PspEntry, fletcher32,
};
use fstart_amdfw_format::efs::BiosDirectorySlot;
use fstart_amdfw_format::{BiosSource, Flash, ImageSlots, Profile, microcode};
use libfuzzer_sys::fuzz_target;

fn walk<E: Entry>(flash: Flash<'_>) {
    let Ok(levels) = Levels::<E>::read_checked(flash, 0) else {
        return;
    };
    for directory in levels.iter() {
        let _ = directory.extent();
        for (entry, data) in directory.files(flash) {
            let range = directory
                .range(entry)
                .expect("files() only yields resolvable entries");
            assert_eq!(range.len(), data.len());
            assert!(range.end <= flash.bytes().len());
        }
    }
    if let Some((directory, entry)) = levels.find(1, None, None) {
        let _ = directory.data(entry);
    }
}

/// Give the directory at offset 0 the checksum of its `count` entries of
/// `entry` bytes.
fn fix_checksum(data: &mut [u8], entry: usize) {
    let Some(count) = data.get(8..12) else {
        return;
    };
    let count = u32::from_le_bytes(count.try_into().unwrap()) as usize;
    let Some(end) = count.checked_mul(entry).and_then(|n| n.checked_add(16)) else {
        return;
    };
    if end <= data.len() {
        let sum = fletcher32(&data[8..end]);
        data[4..8].copy_from_slice(&sum.to_le_bytes());
    }
}

fuzz_target!(|input: &[u8]| {
    let mut data = input.to_vec();
    match data.get(..4) {
        Some(b"$PSP" | b"$PL2") => fix_checksum(&mut data, size_of::<PspEntry>()),
        Some(b"$BHD" | b"$BL2") => fix_checksum(&mut data, size_of::<BiosEntry>()),
        _ => {}
    }
    let data = data.as_slice();
    for bios in [
        BiosSource::Efs(BiosDirectorySlot::Family17hModel00),
        BiosSource::Efs(BiosDirectorySlot::Family17hModel30),
        BiosSource::Efs(BiosDirectorySlot::Family19h),
        BiosSource::ImageSlots(ImageSlots {
            psp_id: 0xbc0d_0400,
        }),
    ] {
        let profile = Profile::for_source(bios);
        for flash in [
            Flash::new(data).with_profile(profile),
            Flash::region(data, 0, 0, profile).with_slot(0),
        ] {
            walk::<PspEntry>(flash);
            walk::<BiosEntry>(flash);
            // What a PSP level 1 leads to: image slots, a BIOS directory.
            if let Ok(level1) = Directory::<PspEntry>::read_checked(flash, 0, Level::One) {
                for slot in level1.image_slots().flatten() {
                    assert!(slot.extent().end <= data.len());
                    let _ = slot.level2();
                }
                let _ = level1.bios_directories();
            }
            if let Ok(Some(combo)) = Combo::read(flash, 0) {
                let _ = combo.extent();
                for entry in combo.entries() {
                    let _ = flash.resolve(entry.directory, 0, 0);
                }
            }
            let _ = flash.psp_directories_from(bios);
            let _ = flash.bios_directories_from(bios);
            let _ = flash.validate_prefix(bios, data.len(), None);
        }
    }
    for patch in microcode::patches(data).flatten() {
        let _ = microcode::equivalence_id(patch);
    }
    if let Some(patch) = microcode::unwrap_signed(data) {
        assert!(patch.len() < data.len());
        let _ = microcode::equivalence_id(patch);
    }
});
