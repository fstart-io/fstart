//! A combined Intel FSP image as the image builder reads it from the user's
//! file, and the hand-off blocks an FSP leaves. Reading never panics, and a
//! component lies within the bytes given.
#![no_main]

use fstart_fsp::{components, hob::HobList};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    for (offset, component) in components(data) {
        let bytes = component.bytes();
        assert_eq!(bytes, &data[offset..offset + bytes.len()]);
        let _ = (
            component.config(),
            component.identity(),
            component.entry_point(),
        );
    }
    if let Ok(list) = HobList::parse(data) {
        assert!(list.iter().count() * 8 <= data.len());
    }
});
