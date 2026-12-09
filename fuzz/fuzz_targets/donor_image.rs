//! A donor file as the browser assembler and `fbuild blobs` receive it: a
//! flash image or a vendor ZIP. Unpacking never panics or exceeds its size
//! limits.
#![no_main]

use fstart_image_build::donor;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(image) = donor::image(data, &|_| true) {
        assert!(image.bytes.len() as u64 <= donor::MAX_DONOR);
    }
    let _ = donor::image_with_member(data, Some("BIOS.ROM"), &|_| true);
});
