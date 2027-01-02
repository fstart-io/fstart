// SPDX-License-Identifier: MIT OR Apache-2.0
//! The board's pads: the OEM CPM GPIO table (`$A10` at `ffb03a1c` of the
//! vendor's V0.07 OemPei: 35 rows and a pin 255 terminator) and the MCIO
//! connector-mode pads. Pins below 256 are FCH 0's, 265 is pin 9 of the
//! remote bank. The multiplexers and outputs agree with a running board. The
//! signals' names are not known.

use fstart_driver_amd::fch::gpio::{Pad, Pin};

const fn cpm(pin: u16, setting: u16) -> Pad {
    Pad::from_cpm(Pin(pin), setting)
}

/// Row 76 of the CPM table, which the TPM needs to answer on the SPI bus.
pub const TPM: Pad = cpm(76, 0x988);
/// High in the CPM table and driven low right after it (OemPei `ffb0262b`).
pub const AFTER_TABLE: Pad = cpm(135, 0xac0);
/// High in the CPM table and driven low before the payload (OemDxe, row at
/// `80b4`). Probably tells the BMC that POST is complete.
pub const POST_COMPLETE: Pad = cpm(137, 0xac0);

/// The OEM CPM table, then the connector-mode pads, in vendor order.
pub const GPIO: [Pad; 39] = [
    cpm(0, 0x888),
    cpm(1, 0x888),
    cpm(2, 0x888),
    cpm(3, 0x988),
    cpm(4, 0x988),
    cpm(5, 0x881),
    cpm(6, 0x881),
    cpm(7, 0x881),
    cpm(12, 0x888),
    cpm(13, 0x888),
    cpm(14, 0x888),
    cpm(16, 0x982),
    cpm(17, 0x982),
    cpm(19, 0x888),
    cpm(20, 0x888),
    cpm(24, 0x888),
    cpm(26, 0x888),
    TPM,
    cpm(87, 0x882),
    cpm(88, 0x882),
    cpm(89, 0x988),
    cpm(104, 0x882),
    cpm(105, 0x882),
    cpm(106, 0x881),
    cpm(107, 0x881),
    cpm(109, 0x882),
    cpm(126, 0x982),
    cpm(135, 0xa81),
    cpm(136, 0x888),
    cpm(137, 0xa81),
    cpm(138, 0x888),
    cpm(139, 0x982),
    cpm(141, 0x981),
    cpm(142, 0x981),
    cpm(265, 0x980),
    // The mode of MCIO3/MCIO4 (21, 22) and MCIO1/MCIO2 (115, 116): low is
    // PCIe, high the vendor's SATA choice, which fstart does not offer.
    // MCIO5/MCIO6 has no such pads.
    cpm(21, 0x8c0),
    cpm(22, 0x8c0),
    cpm(115, 0x8c0),
    cpm(116, 0x8c0),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pad_once() {
        for (i, pad) in GPIO.iter().enumerate() {
            assert!(pad.pin.is_valid());
            assert!(!GPIO[..i].iter().any(|other| other.pin == pad.pin));
        }
    }
}
