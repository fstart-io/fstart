//! `PrologConfig` parsing: arbitrary bytes never panic, and every accepted
//! config satisfies `is_valid()` and round-trips through `as_bytes()`.
#![no_main]

use fstart_core::prolog::{PROLOG_CONFIG_SIZE, PrologConfig};
use libfuzzer_sys::fuzz_target;
use zerocopy::IntoBytes;

fuzz_target!(|data: &[u8]| {
    if let Some(cfg) = PrologConfig::parse(data) {
        assert!(cfg.is_valid());
        assert_eq!(PrologConfig::parse(cfg.as_bytes()), Some(cfg));
        assert!(cfg.ro_flash_offset().is_some());
    }
    if data.len() >= PROLOG_CONFIG_SIZE {
        if let Some(cfg) = PrologConfig::parse(&data[..PROLOG_CONFIG_SIZE]) {
            assert!(cfg.is_valid());
            assert_eq!(PrologConfig::parse(cfg.as_bytes()), Some(cfg));
        }
    }
});
