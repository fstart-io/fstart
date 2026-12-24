// SPDX-License-Identifier: MIT OR Apache-2.0
//! The CPU's links on the board: the x16 slot, the M.2 slot with the two
//! lanes the vendor firmware gives it, and the chipset.
use fstart_driver_amd::{
    dxio::{
        ResetState,
        lanes::{Am4Group, Engine, Lanes, PcieEngine},
        ports::am4::{PortPolicy, ResetAction},
    },
    fch::gpio::Pin,
};
use fstart_platform_amd::am4::{Engines, Links};

mod hda;

/// `device << 16 | vendor` of the CPU's HD audio, whose ID is the codec's.
const HD_AUDIO_SUBSYSTEM: u32 = 0xeb90_1462;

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

pub fn engines() -> Engines {
    let engine = |lanes, pcie, reset| {
        let mut engine = Engine::pcie(0, lanes, pcie);
        engine.gpio_group = reset;
        engine
    };
    [
        engine(
            Lanes::am4(Am4Group::Gfx, 0, 16),
            PcieEngine::new().devfn(3, 1),
            2,
        ),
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
    ]
    .into_iter()
    .collect()
}
