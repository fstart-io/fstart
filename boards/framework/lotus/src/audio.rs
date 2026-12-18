// SPDX-License-Identifier: MIT OR Apache-2.0
//! Framework Laptop 16 Realtek ALC295. The codec reset follows the SSID
//! and precedes the pin defaults. The amplifier coefficients come last.
use fstart_driver_hda::{CodecTable, hda_pin_nc};

pub static CODECS: [CodecTable; 1] = [CodecTable {
    vendor_id: 0x10ec_0295,
    subsystem_id: 0xf111_0005,
    before_pins: &[
        0x0205_001a,
        0x0204_c003,
        0x0205_001a,
        0x0204_8003,
        0x0017_ff00,
    ],
    pins: &[
        (0x12, 0x90a6_0130), // internal microphone
        (0x13, hda_pin_nc(0)),
        (0x14, 0x9017_0110), // internal speakers
        (0x16, hda_pin_nc(0)),
        (0x17, hda_pin_nc(0)),
        (0x18, hda_pin_nc(0)),
        (0x19, hda_pin_nc(0)),
        (0x1a, hda_pin_nc(0)),
        (0x1b, hda_pin_nc(0)),
        (0x1d, 0x4064_1a05), // Realtek SKU
        (0x1e, hda_pin_nc(0)),
        (0x21, 0x0221_1020), // headphone jack
    ],
    after_pins: &[
        0x0205_0063,
        0x0204_cf00,
        0x0205_004a,
        0x0204_2830,
        0x0205_003c,
        0x0204_f254,
        0x0205_003c,
        0x0204_f214,
        0x0205_0038,
        0x0204_8909,
    ],
}];
