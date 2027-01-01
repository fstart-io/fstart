// SPDX-License-Identifier: MIT OR Apache-2.0
//! The vendor Setup's choices, but for SATA on the MCIO connectors.

use crate::mpio::{Bifurcation, Options};
use fstart_driver_amd::{dxio::mpio::LinkSpeed, fch::tasks::env::PowerFailState};
use fstart_options::{Choice, Kind, Knob, Meta, OptionSet};

const X16: Kind = Kind::Enum(&[
    Choice::new(1, "x16"),
    Choice::new(3, "x8+x8"),
    Choice::new(6, "x4+x4+x4+x4"),
]);
const SPEED: Kind = Kind::Enum(&[
    Choice::new(0, "Auto"),
    Choice::new(1, "Gen1"),
    Choice::new(2, "Gen2"),
    Choice::new(3, "Gen3"),
    Choice::new(4, "Gen4"),
    Choice::new(5, "Gen5"),
]);

const fn bifurcation<const I: usize>(key: &'static str, label: &'static str) -> Knob<Options> {
    Knob::new(
        Meta {
            key,
            form: "PCIe bifurcation",
            label,
            help: "How the connector group's lanes split into independent links.",
            kind: X16,
        },
        |o: &Options| o.bifurcation[I] as u32,
        |o, value| {
            o.bifurcation[I] = match value {
                3 => Bifurcation::X8X8,
                6 => Bifurcation::X4X4X4X4,
                _ => Bifurcation::X16,
            };
        },
    )
}

const fn speed<const I: usize>(key: &'static str, label: &'static str) -> Knob<Options> {
    Knob::new(
        Meta {
            key,
            form: "PCIe link speed",
            label,
            help: "Maximum link speed for this connector group.",
            kind: SPEED,
        },
        |o: &Options| o.speed[I] as u32,
        |o, value| {
            o.speed[I] = match value {
                1 => LinkSpeed::Gen1,
                2 => LinkSpeed::Gen2,
                3 => LinkSpeed::Gen3,
                4 => LinkSpeed::Gen4,
                5 => LinkSpeed::Gen5,
                _ => LinkSpeed::Auto,
            };
        },
    )
}

const fn i210<const I: usize>(key: &'static str, label: &'static str) -> Knob<Options> {
    Knob::new(
        Meta::bool(
            key,
            "Onboard devices",
            label,
            "Trains the onboard I210's link.",
        ),
        |o: &Options| o.i210[I].into(),
        |o, value| o.i210[I] = value != 0,
    )
}

pub static PCIE: OptionSet<Options> = OptionSet {
    board: Options::DEFAULT,
    knobs: &[
        bifurcation::<0>("s8047_pcie1_bifurcation", "PCIE#1"),
        bifurcation::<1>("s8047_mcio12_bifurcation", "MCIO1/MCIO2"),
        bifurcation::<2>("s8047_mcio34_bifurcation", "MCIO3/MCIO4"),
        bifurcation::<3>("s8047_mcio56_bifurcation", "MCIO5/MCIO6"),
        bifurcation::<4>("s8047_ocp_bifurcation", "OCP 3.0"),
        speed::<0>("s8047_pcie1_speed", "PCIE#1"),
        speed::<1>("s8047_mcio12_speed", "MCIO1/MCIO2"),
        speed::<2>("s8047_mcio34_speed", "MCIO3/MCIO4"),
        speed::<3>("s8047_mcio56_speed", "MCIO5/MCIO6"),
        speed::<4>("s8047_ocp_speed", "OCP 3.0"),
        Knob::new(
            Meta::bool(
                "s8047_lan12",
                "Onboard devices",
                "Onboard LAN1/LAN2 (BCM57502)",
                "Trains the onboard BCM57502's link.",
            ),
            |o| o.bcm57502.into(),
            |o, value| o.bcm57502 = value != 0,
        ),
        i210::<0>("s8047_lan3", "Onboard LAN3 (I210)"),
        i210::<1>("s8047_lan4", "Onboard LAN4 (I210)"),
        Knob::new(
            Meta::bool(
                "s8047_onboard_vga",
                "Onboard devices",
                "Onboard VGA (AST2600)",
                "Trains the BMC's VGA link. The serial console is unaffected.",
            ),
            |o| o.vga.into(),
            |o, value| o.vga = value != 0,
        ),
        Knob::new(
            Meta::bool(
                "s8047_pcie_compliance",
                "Advanced",
                "PCIe compliance mode",
                "Puts the slots and MCIO links in compliance mode for link testing. Devices may not enumerate.",
            ),
            |o| o.compliance.into(),
            |o, value| o.compliance = value != 0,
        ),
    ],
};

pub static POWER: OptionSet<PowerFailState> = OptionSet {
    board: PowerFailState::On,
    knobs: &[Knob::new(
        Meta {
            key: "power_on_after_fail",
            form: "Power",
            label: "Restore on AC power loss",
            help: "What the host does when AC power returns.",
            kind: Kind::Enum(PowerFailState::CHOICES),
        },
        |state| state.option(),
        |state, value| *state = PowerFailState::from_option(value),
    )],
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_menu_value_round_trips_into_policy() {
        for knob in PCIE.knobs {
            let mut options = PCIE.board;
            assert!(knob.meta.kind.contains((knob.get)(&options)));
            for value in 0..=20 {
                if knob.meta.kind.contains(value) {
                    (knob.set)(&mut options, value);
                    assert_eq!((knob.get)(&options), value, "{}", knob.meta.key);
                    assert_eq!(crate::check_options(&options), Ok(()));
                }
            }
        }
    }
}
