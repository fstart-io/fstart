// SPDX-License-Identifier: MIT OR Apache-2.0
//! The CPU's links on the board: the slot PCI_E1, the M.2 slot with the two
//! lanes the vendor firmware gives it, and the chipset.
use fstart_driver_amd::{
    dxio::{
        ResetState,
        lanes::{Am4Group, Bifurcation, Engine, Lanes, PcieEngine},
        ports::am4::{PortPolicy, ResetAction},
    },
    fch::gpio::Pin,
};
use fstart_platform_amd::am4::{Engines, Links};

mod hda;

/// `device << 16 | vendor` of the CPU's HD audio, whose ID is the codec's.
const HD_AUDIO_SUBSYSTEM: u32 = 0xeb90_1462;

/// One link of the slot: its first lane, its function of device 3 and its
/// reset.
struct Link {
    first: u8,
    function: u8,
    reset: u8,
}

const fn link(first: u8, function: u8, reset: u8) -> Link {
    Link {
        first,
        function,
        reset,
    }
}

const X16: &[Link] = &[link(0, 1, 2)];
const X8X8: &[Link] = &[link(8, 1, 2), link(0, 2, 1)];
const X4X4X4X4: &[Link] = &[link(12, 1, 2), link(8, 2, 1), link(4, 3, 2), link(0, 4, 2)];

/// PCI_E1's links in the vendor firmware's order. MSI's Setup also has
/// x8+x4+x4, but its firmware trains x16 for that with Matisse.
const fn slot_links(split: Bifurcation) -> &'static [Link] {
    match split {
        Bifurcation::X16 => X16,
        Bifurcation::X8x8 => X8X8,
        Bifurcation::X4x4x4x4 => X4X4X4X4,
    }
}

/// The slots' reset beside the FCH's own PCIe reset.
const SLOT_RESET: Pin = Pin(116);

const fn reset(id: u8, state: ResetState, high: bool) -> ResetAction {
    ResetAction {
        id,
        state,
        pin: SLOT_RESET,
        high,
    }
}

pub const LINKS: Links = Links {
    resets: &[
        reset(1, ResetState::Assert, false),
        reset(1, ResetState::Deassert, true),
        reset(2, ResetState::Assert, false),
        reset(2, ResetState::Deassert, true),
        reset(0x80, ResetState::Deassert, true),
    ],
    subsystem: (crate::fch::SUBSYSTEM, HD_AUDIO_SUBSYSTEM),
    hda_verbs: hda::VERBS,
    port: |_| PortPolicy::default(),
};

/// The vendor firmware's descriptors in its order: the M.2 slot and the
/// chipset come after the first two links of PCI_E1, or its only one.
pub fn engines(slot: Bifurcation) -> Engines {
    let engine = |lanes, pcie, reset| {
        let mut engine = Engine::pcie(0, lanes, pcie);
        engine.gpio_group = reset;
        engine
    };
    let of_slot = |link: &Link| {
        engine(
            Lanes::am4(Am4Group::Gfx, link.first, slot.width()),
            PcieEngine::new().devfn(3, link.function),
            link.reset,
        )
    };
    let fixed = [
        engine(
            Lanes::am4(Am4Group::Gpp, 0, 2),
            PcieEngine::new().devfn(1, 1),
            7,
        ),
        engine(
            Lanes::am4(Am4Group::Gpp, 8, 4),
            PcieEngine::new().devfn(1, 3).early_train(),
            3,
        ),
    ];
    let links = slot_links(slot);
    links
        .iter()
        .take(2)
        .map(of_slot)
        .chain(fixed)
        .chain(links.iter().skip(2).map(of_slot))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fstart_driver_amd::{cpu::Silicon, dxio::lanes::validate};

    #[test]
    fn every_split_of_the_slot_is_a_valid_lane_map() {
        for split in [Bifurcation::X16, Bifurcation::X8x8, Bifurcation::X4x4x4x4] {
            assert_eq!(validate(Silicon::Mts, &engines(split)), Ok(()), "{split:?}");
        }
    }
}
