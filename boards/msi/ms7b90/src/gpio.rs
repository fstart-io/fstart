// SPDX-License-Identifier: MIT OR Apache-2.0
//! The FCH pads the vendor firmware (E7B90AMS.1G0) programs, by the point
//! of the boot it does. A pad that occurs twice is set twice, in order. The
//! fan headers' pads are as in the board's own firmware, E7B90AMT.1HD.
use fstart_driver_amd::{
    fch::{
        FchHw,
        gpio::{self, Event, Pad, Pin},
    },
    window::{self, Op},
};

const fn control(pin: u16, mask: u32, value: u32) -> Pad {
    Pad {
        pin: Pin(pin),
        function: None,
        control: value,
        mask,
        event: Event::None,
    }
}
const DIR: u32 = 1 << 23;
const OUT: u32 = 1 << 22;

/// AMD's board tables (CPM `$A19`, `$A10`) and MSI's GPIO 140, before the
/// links train.
const EARLY: &[Pad] = &[
    Pad::from_cpm(Pin(3), 0x0881),
    Pad::from_cpm(Pin(4), 0x0882),
    Pad::from_cpm(Pin(131), 0x0ba0),
    Pad::from_cpm(Pin(2), 0x0882),
    Pad::from_cpm(Pin(3), 0x0881),
    Pad::from_cpm(Pin(4), 0x0882),
    Pad::from_cpm(Pin(5), 0x08c2),
    Pad::from_cpm(Pin(6), 0x0881),
    Pad::from_cpm(Pin(8), 0x08c1),
    Pad::from_cpm(Pin(5), 0x0880),
    Pad::from_cpm(Pin(9), 0x08a1),
    Pad::from_cpm(Pin(17), 0x09c0),
    Pad::from_cpm(Pin(264), 0x09a2),
    Pad::from_cpm(Pin(22), 0x0a82),
    Pad::from_cpm(Pin(265), 0x09a2),
    Pad::from_cpm(Pin(143), 0x0981),
    Pad::from_cpm(Pin(76), 0x09a8),
    Pad::from_cpm(Pin(85), 0x0888),
    Pad::from_cpm(Pin(89), 0x0882),
    Pad::from_cpm(Pin(90), 0x0aa2),
    Pad::from_cpm(Pin(91), 0x0888),
    Pad::from_cpm(Pin(96), 0x08a2),
    Pad::from_cpm(Pin(97), 0x08c0),
    Pad::from_cpm(Pin(98), 0x08c0),
    Pad::from_cpm(Pin(99), 0x08c2),
    Pad::from_cpm(Pin(100), 0x08c2),
    Pad::from_cpm(Pin(115), 0x08ac),
    Pad::from_cpm(Pin(116), 0x08a8),
    Pad::from_cpm(Pin(129), 0x08a8),
    Pad::from_cpm(Pin(130), 0x0888),
    Pad::from_cpm(Pin(131), 0x08a8),
    Pad::from_cpm(Pin(132), 0x08ac),
    control(140, DIR | OUT, DIR | OUT),
];

/// SbPei, with the chipset running, and the state the vendor returns these
/// pins to before the OS. In between it changes them at the PCI scan and in
/// the boot manager, which looks like the board's debug LEDs.
const CHIPSET: &[Pad] = &[
    control(141, DIR, DIR),
    control(141, OUT, 0),
    control(140, DIR, DIR),
    control(140, OUT, OUT),
    control(138, DIR, DIR),
    control(138, OUT, OUT),
    control(137, DIR, DIR),
    control(137, OUT, OUT),
];

/// SioProtocol, before the OS. GPIOs 6, 8 and 90 select how the CPU fan's
/// and the two system fans' headers control speed: high for PWM, low for DC.
const LATE: &[Pad] = &[
    Pad::mux(Pin(6), 0),
    Pad::mux(Pin(96), 1),
    control(96, DIR, 0),
    Pad::mux(Pin(8), 0),
    Pad::mux(Pin(90), 2),
    control(6, DIR | OUT, DIR | OUT),
    control(8, DIR | OUT, DIR | OUT),
    control(90, DIR | OUT, DIR | OUT),
];

/// CPM's GEVENT 8: an SCI on GPE 8, no SMI.
const GEVENT8: &[Op] = &[
    Op::rmw(0x0208, 4, 1 << 8, 0),
    Op::rmw(0x020c, 4, 1 << 8, 0),
    Op::rmw(0x0214, 4, 1 << 8, 0),
    Op::rmw(0x0220, 4, 1 << 8, 0),
    Op::rmw(0x0248, 1, 0x1f, 8),
    Op::rmw(0x0298, 4, 1 << 8, 0),
    Op::rmw(0x02a0, 4, 3 << 16, 0),
];

/// The SCI map's entries the board changes: SMI bank offset and GPE.
pub const SCI_OVERRIDES: &[(u8, u8)] = &[
    (0x48, 0x08),
    (0x78, 0x19),
    (0x79, 0x19),
    (0x58, 0x18),
    (0x59, 0x18),
    (0x5a, 0x18),
    (0x70, 0x01),
];
/// The late interrupt routes of the FCH's devices.
pub const PCI_INTR_LATE: &[(u8, u8)] = &[
    (0xf4, 3),
    (0xf5, 4),
    (0xf8, 3),
    (0xf9, 4),
    (0xf0, 4),
    (0xf1, 0x0b),
    (0xf2, 0x0a),
    (0xf3, 6),
    (0xf6, 0x0e),
    (0xf7, 0x0f),
];

pub fn early(fch: &impl FchHw) {
    gpio::configure_all(fch.acpi(), EARLY);
}

pub fn chipset(fch: &impl FchHw) {
    gpio::configure_all(fch.acpi(), CHIPSET);
}

pub fn late(fch: &impl FchHw) {
    window::apply(fch.acpi(), GEVENT8);
    gpio::configure_all(fch.acpi(), LATE);
}

/// High while a USB port draws too much current. The vendor's setup program
/// (AMITSE 0x56b68) checks these before it boots, and turns the board off.
const OVER_CURRENT: [Pin; 4] = [Pin(16), Pin(17), Pin(264), Pin(265)];

/// Report a USB port that draws too much current. The boot goes on: the
/// port's own switch limits it.
pub fn report_over_current(fch: &impl FchHw) {
    for pin in OVER_CURRENT {
        if gpio::read(fch.acpi(), pin) {
            fstart_log::error!("ms7b90: USB over-current on GPIO {}", pin.0);
        }
    }
}
