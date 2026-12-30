// SPDX-License-Identifier: MIT OR Apache-2.0
//! The settings the user may change, at the defaults of the board's own
//! firmware (E7B90AMT.1HD).
use fstart_driver_amd::dxio::lanes::{Bifurcation, Bifurcations};
use fstart_options::{Knob, Meta, OptionSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// How PCI_E1 splits the CPU's graphics lanes.
    pub slot: Bifurcation,
    /// Turn on when AC power returns.
    pub power_on_after_fail: bool,
}

/// The board has one such slot.
impl Bifurcations for Options {
    fn bifurcation(&self, _slot: usize) -> Option<Bifurcation> {
        Some(self.slot)
    }
    fn set_bifurcation(&mut self, _slot: usize, bifurcation: Option<Bifurcation>) {
        if let Some(split) = bifurcation {
            self.slot = split;
        }
    }
}

pub static OPTIONS: OptionSet<Options> = OptionSet {
    board: Options {
        slot: Bifurcation::X4x4x4x4,
        power_on_after_fail: true,
    },
    knobs: &[
        Bifurcation::knob::<Options, 0>("ms7b90_pci_e1_bifurcation", "PCI_E1 bifurcation", false),
        // MSI's "last state" needs its SMI handler to tell the Super I/O of
        // each shutdown (PowerLossSmi).
        Knob::new(
            Meta::bool(
                "power_on_after_fail",
                "Power",
                "Power on after AC power loss",
                "Whether the system turns on when AC power returns.",
            ),
            |o| o.power_on_after_fail.into(),
            |o, value| o.power_on_after_fail = value != 0,
        ),
    ],
};
