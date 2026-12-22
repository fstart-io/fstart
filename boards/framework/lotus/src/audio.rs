// SPDX-License-Identifier: MIT OR Apache-2.0
//! Framework Laptop 16 ALC295, both speaker outputs enabled. The headphone
//! jack is a USB expansion card. Keep the order and repeated writes of the
//! vendor firmware's two-output program.
use fstart_driver_hda::{
    CodecAddr, VerbStream, hda_pin_cfg, hda_subvendor, hda_verb, hda_verb16, pin_not_connected,
};

pub static CODECS: [VerbStream; 1] = [VerbStream {
    vendor_id: 0x10ec_0295,
    verbs: &ALC295,
}];

/// The stream is written for codec 0; the driver addresses it to the codec
/// that answers.
const CODEC: CodecAddr = CodecAddr::new(0);

/// Set the coefficient index of the processing widget `nid` (verb 5), then
/// write the coefficient (verb 4).
const fn coef(nid: u8, index: u16, value: u16) -> [u32; 2] {
    [
        hda_verb16(CODEC, nid, 0x5, index),
        hda_verb16(CODEC, nid, 0x4, value),
    ]
}

const NC: u32 = pin_not_connected(0, 0).encode();
const SPEAKER: u32 = 0x9017_0110;
const PINS: &[[u32; 4]] = &[
    hda_pin_cfg(CODEC, 0x12, 0x90a6_0120), // internal microphone
    hda_pin_cfg(CODEC, 0x13, 0x4000_0000),
    hda_pin_cfg(CODEC, 0x14, SPEAKER),
    hda_pin_cfg(CODEC, 0x16, NC),
    hda_pin_cfg(CODEC, 0x17, SPEAKER),
    hda_pin_cfg(CODEC, 0x18, NC),
    hda_pin_cfg(CODEC, 0x19, NC),
    hda_pin_cfg(CODEC, 0x1a, NC),
    hda_pin_cfg(CODEC, 0x1b, NC),
    hda_pin_cfg(CODEC, 0x1d, 0x4063_002d), // Realtek SKU
    hda_pin_cfg(CODEC, 0x1e, NC),
    hda_pin_cfg(CODEC, 0x21, NC),
];

const SETUP: &[[u32; 2]] = &[
    coef(0x20, 0x3c, 0xf2d4),
    coef(0x20, 0x3c, 0xf214),
    coef(0x20, 0x38, 0x7909),
    coef(0x5c, 0x00, 0x3482),
    coef(0x20, 0x10, 0x0020),
    coef(0x5d, 0x06, 0x4c50),
    coef(0x20, 0x30, 0x9000),
    coef(0x20, 0x37, 0xfe15),
    coef(0x53, 0x00, 0x203a),
    coef(0x53, 0x00, 0x203a),
    coef(0x20, 0x40, 0x8800),
    coef(0x5a, 0x01, 0x001f),
    coef(0x20, 0x35, 0x8d6a),
    coef(0x20, 0x35, 0x8d6a),
];

/// The two processing widgets use the same filter coefficients.
const fn filter(nid: u8) -> [[u32; 2]; 16] {
    [
        coef(nid, 0x1d, 0x0800),
        coef(nid, 0x1e, 0x0800),
        coef(nid, 0x03, 0x1b55),
        coef(nid, 0x04, 0x0000),
        coef(nid, 0x0f, 0xc727),
        coef(nid, 0x10, 0x1957),
        coef(nid, 0x11, 0xf482),
        coef(nid, 0x12, 0xd934),
        coef(nid, 0x13, 0x09fe),
        coef(nid, 0x14, 0xf405),
        coef(nid, 0x15, 0xdc4f),
        coef(nid, 0x16, 0x127a),
        coef(nid, 0x17, 0x1d18),
        coef(nid, 0x18, 0x0000),
        coef(nid, 0x19, 0x0893),
        coef(nid, 0x1a, 0x0fed),
    ]
}

/// One amplifier transaction through the Realtek vendor widget. The two
/// 0x4100/0x1888 transactions are distinct from ordinary register writes.
const fn transfer(control: u16, register: u16, data: u8) -> [[u32; 2]; 5] {
    [
        coef(0x20, 0x24, 0x0010),
        coef(0x20, 0x25, control),
        coef(0x20, 0x26, register),
        coef(0x20, 0x28, data as u16),
        coef(0x20, 0x29, 0xb023),
    ]
}

const fn amp(register: u16, data: u8) -> [[u32; 2]; 5] {
    transfer(0, register, data)
}

const AMP: &[[[u32; 2]; 5]] = &[
    amp(0xc000, 0x01),
    amp(0xea00, 0x47),
    amp(0xf20d, 0x00),
    amp(0xf212, 0x3e),
    amp(0xc001, 0x02),
    amp(0xc003, 0x22),
    amp(0xc004, 0x44),
    amp(0xc005, 0x44),
    amp(0xc007, 0x64),
    amp(0xc00e, 0xe7),
    amp(0xf223, 0x7f),
    amp(0xf224, 0xdb),
    amp(0xf225, 0xee),
    amp(0xf226, 0x3f),
    amp(0xf227, 0x0f),
    amp(0xf21a, 0x78),
    amp(0xf242, 0x3c),
    amp(0xc120, 0x40),
    amp(0xc125, 0x03),
    amp(0xc321, 0x0b),
    amp(0xc200, 0xd8),
    amp(0xc201, 0x27),
    amp(0xc202, 0x0f),
    amp(0xc400, 0x0e),
    amp(0xc401, 0x43),
    amp(0xc402, 0xe0),
    amp(0xc403, 0x00),
    amp(0xc404, 0x4c),
    amp(0xc406, 0x40),
    amp(0xc407, 0x02),
    amp(0xc408, 0x3f),
    amp(0xc300, 0x01),
    amp(0xc125, 0x03),
    amp(0xdf00, 0x10),
    amp(0xdf5f, 0x01),
    amp(0xdf60, 0xa7),
    amp(0xc203, 0x84),
    amp(0xc206, 0x78),
    amp(0xf10a, 0x0b),
    amp(0xf10b, 0x4c),
    amp(0xf104, 0xf4),
    amp(0xf105, 0x03),
    amp(0xf109, 0xe0),
    amp(0xf10b, 0x5c),
    amp(0xf104, 0xf4),
    amp(0xf105, 0x04),
    amp(0xf109, 0x65),
    amp(0xf10b, 0x5c),
    amp(0xf104, 0xf7),
    amp(0xf105, 0x30),
    amp(0xf109, 0x06),
    amp(0xf10b, 0x5c),
    amp(0xf104, 0xf7),
    amp(0xf105, 0x31),
    amp(0xf109, 0x03),
    amp(0xf10b, 0x5c),
    amp(0xe706, 0x0f),
    amp(0xe707, 0x30),
    amp(0xe806, 0x0f),
    amp(0xe807, 0x30),
    amp(0xce04, 0x02),
    amp(0xce05, 0x87),
    amp(0xce06, 0xa2),
    amp(0xce07, 0x6c),
    amp(0xcf04, 0x02),
    amp(0xcf05, 0x87),
    amp(0xcf06, 0xa2),
    amp(0xcf07, 0x6c),
    amp(0xce60, 0xe3),
    amp(0xc130, 0x51),
    amp(0xe000, 0xa8),
    transfer(0x4100, 0x1888, 0),
    amp(0xc121, 0x0b),
    amp(0xea00, 0x40),
    amp(0xf800, 0x20),
    amp(0xf102, 0x00),
    amp(0xf103, 0x00),
    amp(0xf104, 0xf5),
    amp(0xf105, 0x23),
    amp(0xf109, 0x04),
    amp(0xf10a, 0x0b),
    amp(0xf10b, 0x4c),
    amp(0xf10b, 0x5c),
    transfer(0x4100, 0x1888, 0),
    amp(0xc121, 0x0b),
    amp(0xf102, 0x00),
    amp(0xf103, 0x00),
    amp(0xf104, 0xf5),
    amp(0xf105, 0x23),
    amp(0xf109, 0x00),
    amp(0xf10a, 0x0b),
    amp(0xf10b, 0x4c),
    amp(0xf10b, 0x5c),
];

// Expand at compile time. No amp interpreter or large temporary on the stack.
const ALC295: [u32; 1096] = {
    let mut groups: &[&[u32]] = &[
        &coef(0x20, 0x1a, 0x8003),
        &coef(0x20, 0x1a, 0xc003),
        &hda_subvendor(CODEC, 0xf111_0005),
        &[hda_verb(CODEC, 1, 0x7ff, 0); 4], // function reset
        PINS.as_flattened(),
        SETUP.as_flattened(),
        &[
            hda_verb(CODEC, 1, 0x705, 0),
            hda_verb(CODEC, 0x17, 0x705, 0),
        ], // D0
        &[hda_verb(CODEC, 0x17, 0x707, 0x40); 2], // enable speaker output
        [coef(0x53, 0, 0x23da); 2].as_flattened(),
        filter(0x53).as_flattened(),
        &coef(0x54, 0, 0x2000),
        filter(0x54).as_flattened(),
        &coef(0x53, 0, 0xe3da),
        &coef(0x20, 0x38, 0x7909),
        AMP.as_flattened().as_flattened(),
    ];
    let mut verbs = [0; 1096];
    let mut remaining = verbs.as_mut_slice();
    while let Some((group, rest)) = groups.split_first() {
        let (dst, tail) = remaining.split_at_mut(group.len());
        dst.copy_from_slice(group);
        remaining = tail;
        groups = rest;
    }
    assert!(remaining.is_empty());
    verbs
};
