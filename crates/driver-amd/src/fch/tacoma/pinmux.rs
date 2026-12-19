// SPDX-License-Identifier: MIT OR Apache-2.0
//! Phoenix pins: the 81 pads of GPIO bank 0 (pins 0-157) and the IOMUX
//! function that makes each a GPIO. Native functions are the boards'
//! [`crate::fch::gpio::Pad::native`] values.

/// The pin numbers below 158 without a pad.
pub const RESERVED: &[u8] = &[
    13, 14, 15, 25, 28, 33, 34, 35, 36, 37, 41, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55,
    56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 71, 72, 73, 82, 83, 87, 88, 93, 94, 95, 96, 97, 98,
    99, 100, 101, 102, 103, 108, 109, 110, 111, 112, 117, 118, 119, 120, 121, 122, 123, 124, 125,
    126, 127, 128, 129, 133, 134, 149, 150, 151, 152,
];

/// The IOMUX function that makes `pin` a GPIO, `None` without a pad.
pub const fn gpio_function(pin: u8) -> Option<u8> {
    match pin {
        3..=11 | 27 | 32 | 40 | 42 | 86 | 130 | 135..=144 | 153..=157 => Some(0),
        0..=2
        | 12
        | 16..=18
        | 22..=24
        | 26
        | 29
        | 31
        | 38
        | 39
        | 67..=70
        | 74..=81
        | 84
        | 85
        | 91
        | 92
        | 104..=107
        | 115
        | 116
        | 131 => Some(1),
        21 | 30 | 89 | 90 | 132 | 145..=148 => Some(2),
        19 | 20 | 113 | 114 => Some(3),
        _ => None,
    }
}

/// The pin numbers below 158 are the 81 pads, each with its GPIO
/// function, and the reserved ones, which have none; 158 is no pin.
const _: () = {
    let (mut pin, mut pads) = (0u8, 0);
    while pin < 158 {
        let mut reserved = false;
        let mut n = 0;
        while n < RESERVED.len() {
            reserved |= RESERVED[n] == pin;
            n += 1;
        }
        assert!(gpio_function(pin).is_some() != reserved);
        if !reserved {
            pads += 1;
        }
        pin += 1;
    }
    assert!(pads == 81);
    assert!(gpio_function(158).is_none());
};
