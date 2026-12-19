//! A PCI expansion ROM as the firmware reads it from a device and as the
//! host tools find it in a flash image. Reading never panics, and an image
//! is as large as its header says and lies within the bytes given.
#![no_main]

use fstart_pci::rom::{self, X86Image};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let size = rom::x86_size(data);
    if let Some(image) = X86Image::parse(data) {
        assert_eq!(Some(image.bytes().len()), size);
        assert_eq!(image.bytes(), &data[..image.bytes().len()]);
        let _ = image.is_for(0x1002, 0x15d8);
    }
});
