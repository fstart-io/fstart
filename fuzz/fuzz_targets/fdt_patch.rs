//! Device trees a payload brings: patching one in place never panics or
//! writes past the buffer, and a failed `bootargs` or `memory` patch
//! leaves it unmodified.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut buf = data.to_vec();
    buf.resize(data.len() + 512, 0);
    let original = buf.clone();
    if fstart_fdt::set_bootargs(&mut buf, "console=ttyS0,115200").is_err() {
        assert_eq!(buf, original);
    }
    let before = buf.clone();
    if fstart_fdt::set_memory(&mut buf, 0x8000_0000, 0x4000_0000).is_err() {
        assert_eq!(buf, before);
    }
    let _ = fstart_fdt::enable_chosen_simple_framebuffer(
        &mut buf,
        "framebuffer-hdmi",
        0xbe00_0000,
        0x80_0000,
        1920,
        1080,
        7680,
        "x8r8g8b8",
    );
});
