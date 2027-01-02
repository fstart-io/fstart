// SPDX-License-Identifier: MIT OR Apache-2.0
//! The S8047GM4NRE-2V's lanes: the `$A26` table at `ffb03e2c` and the
//! connector rows at `ffb03894` of the vendor's V0.07 OemPei. The live
//! board has the BCM57502, the I210s and the BMC where they say.

use fstart_driver_amd::dxio::mpio::{LinkSpeed, Port};
use heapless::Vec;

/// Every connector x4x4x4x4 and the six onboard ports.
pub const MAX_PORTS: usize = 4 * CONNECTORS.len() + 6;

/// How a connector's sixteen lanes are divided; the values are the vendor's
/// Setup's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Bifurcation {
    X16 = 1,
    X8X8 = 3,
    X4X4X4X4 = 6,
}

impl Bifurcation {
    const fn width(self) -> u8 {
        match self {
            Self::X16 => 16,
            Self::X8X8 => 8,
            Self::X4X4X4X4 => 4,
        }
    }
}

/// The root ports a connector's links ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RootPorts {
    Auto,
    /// Functions 1 up of the device, in lane order.
    Ascending(u8),
    /// Functions 4 down of the device, in lane order.
    Descending(u8),
}

impl RootPorts {
    const fn of(self, link: u8) -> (u8, u8) {
        match self {
            Self::Auto => (0, 0),
            Self::Ascending(device) => (device, link + 1),
            Self::Descending(device) => (device, 4 - link),
        }
    }
}

struct Connector {
    /// The first of sixteen lanes.
    start: u8,
    roots: RootPorts,
}

/// In the order of the vendor's Setup: PCIE#1, MCIO1/MCIO2, MCIO3/MCIO4,
/// MCIO5/MCIO6 and OCP 3.0.
const CONNECTORS: [Connector; 5] = [
    Connector {
        start: 112,
        roots: RootPorts::Auto,
    },
    Connector {
        start: 80,
        roots: RootPorts::Ascending(3),
    },
    Connector {
        start: 0,
        roots: RootPorts::Descending(1),
    },
    Connector {
        start: 16,
        roots: RootPorts::Ascending(1),
    },
    Connector {
        start: 48,
        roots: RootPorts::Auto,
    },
];

/// The first lane of the BCM57502, two ports of 25 GbE.
pub const LAN_BCM57502: u8 = 104;
/// The lanes of the two I210s.
pub const LAN_I210: [u8; 2] = [132, 133];
/// The lane of the BMC's display link.
pub const BMC_VGA: u8 = 134;

#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// By connector, in the order of the vendor's Setup.
    pub bifurcation: [Bifurcation; CONNECTORS.len()],
    pub speed: [LinkSpeed; CONNECTORS.len()],
    pub compliance: bool,
    pub bcm57502: bool,
    pub i210: [bool; 2],
    pub vga: bool,
}

impl Options {
    pub const DEFAULT: Self = Self {
        bifurcation: [
            Bifurcation::X16,
            Bifurcation::X4X4X4X4,
            Bifurcation::X4X4X4X4,
            Bifurcation::X4X4X4X4,
            Bifurcation::X16,
        ],
        speed: [LinkSpeed::Auto; CONNECTORS.len()],
        compliance: false,
        bcm57502: true,
        i210: [true; 2],
        vga: true,
    };
}

/// The ports to train for `options`.
pub fn ports(options: &Options) -> Vec<Port, MAX_PORTS> {
    let connectors = (CONNECTORS.iter())
        .zip(options.bifurcation)
        .zip(options.speed)
        .flat_map(|((connector, bifurcation), speed)| {
            let width = bifurcation.width();
            (0..16 / width).map(move |link| {
                let start = connector.start + link * width;
                let (device, function) = connector.roots.of(link);
                Port {
                    device,
                    function,
                    max_speed: speed,
                    target_speed: speed,
                    compliance: options.compliance,
                    ..Port::pcie(start, start + width - 1)
                }
            })
        });
    // Two x4 ports that neither Setup nor SMBIOS names, perhaps M.2.
    let x4 = [(96, 1), (100, 2)].map(|(start, function)| Port {
        device: 3,
        function,
        ..Port::pcie(start, start + 3)
    });
    let bcm57502 = Port {
        device: 3,
        function: 3,
        ..Port::pcie(LAN_BCM57502, LAN_BCM57502 + 7)
    };
    let x1 = |lane, target_speed| Port {
        target_speed,
        ..Port::pcie(lane, lane)
    };
    let [lan3, lan4] = LAN_I210.map(|lane| x1(lane, LinkSpeed::Gen1));
    let onboard = [
        (options.bcm57502, bcm57502),
        (options.i210[0], lan3),
        (options.i210[1], lan4),
        (options.vga, x1(BMC_VGA, LinkSpeed::Gen2)),
    ];
    connectors
        .chain(x4)
        .chain((onboard.into_iter()).filter_map(|(enabled, port)| enabled.then_some(port)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fstart_driver_amd::dxio::rs;

    /// Every choice of the menu is a set of ports the I/O die takes, with
    /// IOS1 fused off too, and no lane is in two of them.
    #[test]
    fn every_bifurcation_fits_the_io_die() {
        const CHOICES: [Bifurcation; 3] =
            [Bifurcation::X16, Bifurcation::X8X8, Bifurcation::X4X4X4X4];
        for mut choice in 0..CHOICES.len().pow(CONNECTORS.len() as u32) {
            let options = Options {
                bifurcation: core::array::from_fn(|_| {
                    let bifurcation = CHOICES[choice % CHOICES.len()];
                    choice /= CHOICES.len();
                    bifurcation
                }),
                ..Options::DEFAULT
            };
            let mut lanes = [false; 135];
            for port in ports(&options) {
                rs::build(&[0, 1, 2, 3], &port, 0).unwrap();
                rs::build(&[0, 2, 3], &port, 0).unwrap();
                for lane in port.start..=port.end {
                    assert!(!core::mem::replace(&mut lanes[usize::from(lane)], true));
                }
            }
            assert_eq!(lanes.iter().filter(|&&used| used).count(), 5 * 16 + 16 + 3);
        }
    }
}
