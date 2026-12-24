//! A donor file as the browser assembler and `fbuild blobs` receive it: a
//! flash image or a vendor ZIP, and the compressed sections of its firmware
//! volumes. Unpacking never panics or exceeds its size limits.
#![no_main]

use fstart_image_build::{amd::uefi, donor};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(image) = donor::image(data, &|_| true) {
        assert!(image.bytes.len() as u64 <= donor::MAX_DONOR);
    }
    let expanded: usize = uefi::lzma_sections(data)
        .map(|(_, bytes)| bytes.len())
        .sum();
    assert!(expanded <= uefi::MAX_EXPANSION);
    let _ = donor::image_with_member(data, Some("BIOS.ROM"), &|_| true);
});
