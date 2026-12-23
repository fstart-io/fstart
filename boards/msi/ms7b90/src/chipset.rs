// SPDX-License-Identifier: MIT OR Apache-2.0
//! The B450 as the vendor firmware (E7B90AMS.1G0) configures it at its
//! Setup defaults: every USB and SATA port on, SATA in AHCI mode.
use fstart_driver_amd::promontory::{DevSlp, Policy, Preload, SataMode, SataPolicy, UsbPolicy};
use fstart_platform_amd::am4::{Chipset, Straps};

static POLICY: Policy = Policy {
    preload: Preload {
        key: 0x1234_5678,
        port_enable: [0x1e, 0x1e, 0x7e],
        b51c_bit3: false,
        c51f_ports: 0,
    },
    usb: UsbPolicy {
        gen1: true,
        gen2: true,
        equalization: true,
        redriver: true,
        reg_6d_bit5: true,
        enabled_ports: 0xff,
        phy_9a: [[0xf0, 0xf0, 0x14, 0x13, 0x04, 0x09]; 2],
        phy_bcd: [[0xf0, 0x14, 0xf0, 0x1c]; 3],
        equalizer: [[0x1d, 0xd4, 0x41]; 4],
        indexed_port_tuning: [[0x00, 0x24, 0x38, 0x06]; 8],
    },
    sata: SataPolicy {
        mode: SataMode::Ahci,
        enabled_ports: 0xff,
        devslp: [DevSlp::Disabled; 2],
        dc8_bit3_ports: 0,
        d0a_bit0: false,
        d0a_bit1: false,
        d00_bit26: true,
        d00_bit13: true,
        d00_bit14: true,
    },
};

/// The board's ID straps on the chipset's GPIOs 5-7, and GPIO 0, which the
/// vendor firmware drives high.
pub const CHIPSET: Chipset = Chipset {
    policy: &POLICY,
    straps: Straps {
        mask: 0xe0,
        expected: 0xc0,
    },
    outputs: (0x01, 0x01),
};
