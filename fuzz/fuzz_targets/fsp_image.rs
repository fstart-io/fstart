//! A combined Intel FSP image as the image builder reads it from the user's
//! file, and the hand-off blocks an FSP leaves. Reading and rebasing never
//! panic, and a component lies within the bytes given.
#![no_main]

use fstart_fsp::{components, hob::HobList, rebase_in_place};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let target_base = data
        .get(..4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) & !0xfff)
        .unwrap_or(0xff55_0000);
    for (offset, component) in components(data) {
        let bytes = component.bytes();
        assert_eq!(bytes, &data[offset..offset + bytes.len()]);
        let _ = (
            component.defaults::<0x80>(component.identity()),
            component.entry_point(),
        );
        let mut copy = bytes.to_vec();
        let _ = rebase_in_place(&mut copy, target_base);
    }
    if let Ok(list) = HobList::parse(data) {
        assert!(list.iter().count() * 8 <= data.len());
    }
});
