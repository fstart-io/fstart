//! Untrusted `.bundle.zip` archives as `fbuild compose-bundle` and the
//! browser assembler receive them: `Bundle::decode` never panics and every
//! accepted manifest entry is present in memory within the size bounds.
#![no_main]

use fstart_image_build::bundle::{self, Bundle};
use fstart_image_build::files::Files;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(decoded) = Bundle::decode(data) {
        assert_eq!(decoded.manifest.format_version, bundle::VERSION);
        let mut total = 0u64;
        for (path, member) in &decoded.manifest.files {
            total = total.saturating_add(member.size);
            assert!(member.size <= bundle::MAX_FILE);
            let bytes = decoded.files.read(path).expect("decoded member missing");
            assert_eq!(bytes.len() as u64, member.size);
        }
        assert!(total <= bundle::MAX_BUNDLE);
    }
});
