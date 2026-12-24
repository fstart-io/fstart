// SPDX-License-Identifier: MIT OR Apache-2.0
//! GMKtec K11 ALC269: the internal microphone and speaker, and the headset
//! jack. The vendor firmware has two programs and selects one by GPIO 31.
//! This is the one of a level that reads high, which the unit's codec has:
//! its headphones are on pin 0x15, where the other program has 0x21.
use fstart_driver_hda::{
    CodecAddr, VerbStream, concat_verbs, hda_pin_cfg, hda_subvendor, hda_verb, hda_verb16,
    pin_not_connected,
};

pub static CODECS: [VerbStream; 1] = [VerbStream {
    vendor_id: 0x10ec_0269,
    verbs: &ALC269,
}];

/// The stream is written for codec 0; the driver addresses it to the codec
/// that answers.
const CODEC: CodecAddr = CodecAddr::new(0);

/// Set the coefficient index of the Realtek vendor widget (verb 5), then
/// write the coefficient (verb 4).
const fn coef(index: u16, value: u16) -> [u32; 2] {
    [
        hda_verb16(CODEC, 0x20, 0x5, index),
        hda_verb16(CODEC, 0x20, 0x4, value),
    ]
}

/// Function group reset, sent four times as the vendor firmware does.
const RESET: [u32; 4] = [hda_verb(CODEC, 0x01, 0x7ff, 0); 4];

const NC: u32 = pin_not_connected(0, 0).encode();
const PINS: &[[u32; 4]] = &[
    hda_pin_cfg(CODEC, 0x12, 0x90a6_0140), // internal microphone
    hda_pin_cfg(CODEC, 0x14, 0x9017_0120), // internal speaker
    hda_pin_cfg(CODEC, 0x15, 0x0421_4010), // headphones
    hda_pin_cfg(CODEC, 0x17, 0x4000_0000),
    hda_pin_cfg(CODEC, 0x18, 0x04a1_9030), // headset microphone
    hda_pin_cfg(CODEC, 0x19, NC),
    hda_pin_cfg(CODEC, 0x1a, NC),
    hda_pin_cfg(CODEC, 0x1b, NC),
    hda_pin_cfg(CODEC, 0x1d, 0x40e5_a145), // Realtek SKU
    hda_pin_cfg(CODEC, 0x1e, NC),
];

const SETUP: &[[u32; 2]] = &[
    coef(0x18, 0x0184),
    coef(0x1c, 0x2800),
    coef(0x24, 0x0000),
    coef(0x04, 0x0080),
    coef(0x08, 0x0300),
    coef(0x0c, 0x3f00),
    coef(0x15, 0x8002),
    coef(0x15, 0x8002),
    // Mixers 0Ch and 0Dh: input 0 muted. Converters 02h and 03h: stream 1.
    [
        hda_verb16(CODEC, 0x0c, 0x3, 0x7080),
        hda_verb(CODEC, 0x02, 0x706, 0x10),
    ],
    [
        hda_verb16(CODEC, 0x0d, 0x3, 0x7080),
        hda_verb(CODEC, 0x03, 0x706, 0x10),
    ],
];

const ALC269: [u32; 68] = concat_verbs(&[
    &hda_subvendor(CODEC, 0x10ec_12e8),
    &RESET,
    PINS.as_flattened(),
    SETUP.as_flattened(),
]);
