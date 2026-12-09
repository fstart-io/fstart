//! APCB images from a donor or a board directory: reading and editing them
//! never panics, an edit in place keeps the declared size, and a repaired
//! checksum checks.
#![no_main]

use fstart_amdfw_format::apcb::{self, token, v2};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if apcb::version(data).is_err() {
        return;
    }
    let size = apcb::size(data);
    let _ = apcb::checksum_ok(data);
    let _ = apcb::unique_instance(data);
    if let Ok(Some(tail)) = apcb::hmac_tail(data) {
        let _ = apcb::hmac_used(tail);
    }
    let _ = apcb::walk(data, |_| false);
    let _ = token::token_entries(data, |entry, _| {
        token::entry_tokens(data, entry).for_each(drop);
    });
    let _ = v2::read_gpio_id(data);
    let _ = v2::read_param(data, 0x1704, 0x0003, 0x0001);

    let mut edited = data.to_vec();
    let gpio = v2::write_gpio_id(
        &mut edited,
        [[132, 1, 0], [90, 1, 0], [86, 3, 0], [69, 1, 0]],
    );
    let param = v2::update_param(&mut edited, 0x1704, 0x0003, 0x0001, 1);
    if gpio.is_ok() || param.is_ok() {
        assert_eq!(apcb::size(&edited), size, "an edit in place keeps the size");
    }
    if apcb::fix_checksum(&mut edited).is_ok() {
        assert_eq!(apcb::checksum_ok(&edited), Ok(true));
    }
});
