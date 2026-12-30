// SPDX-License-Identifier: MIT OR Apache-2.0
//! MSI MS-7B90 (B450M-S01, sold as B450M BAZOOKA PLUS): socket AM4, a B450
//! chipset, an NCT6797D Super I/O with COM1.
//!
//! The board came with E7B90AMT.1HD (AGESA 1.2.0.8), which MSI doesn't
//! publish. What is cited from MSI's download E7B90AMS.1G0 is the same in
//! it; [`options`], [`power`], [`superio`] and the fan pads of [`gpio`] differ.
#![cfg_attr(not(test), no_std)]
extern crate alloc;
pub mod chipset;
pub mod fch;
pub mod gpio;
pub mod links;
pub mod options;
pub mod power;
#[cfg(feature = "smm")]
pub mod smm;
pub mod superio;
pub mod voltage;

use fstart_driver_amd::{
    ccx::{self, pm::CstatePolicy},
    cpu::Silicon,
    df, dxio,
    nbio::NbioPolicy,
};
use fstart_driver_uart::ns16550::{AccessMode, Ns16550Config};
use fstart_platform_amd::{
    am4::{Config, Power},
    board::SocId,
    silicon::Policy,
};

/// COM1 of the Super I/O.
pub const CONSOLE: Ns16550Config = Ns16550Config {
    regs: AccessMode::Pio { base: 0x3f8 },
    clock_freq: 1_843_200,
    baud_rate: 115_200,
};

/// The board's SMBIOS identity.
pub const SMBIOS: fstart_platform_amd::acpi::SmbiosIdentity<'static> =
    fstart_platform_amd::acpi::SmbiosIdentity::new("Micro-Star International Co., Ltd.", "MS-7B90");

/// The vendor firmware's C-state ports.
const CSTATES: CstatePolicy = CstatePolicy {
    enable: true,
    cc6: true,
    io_base: 0x413,
};

fn config(silicon: Silicon, power: Power) -> Config {
    Config {
        silicon: Policy {
            df: df::plan::Policy::am4(),
            nbio: NbioPolicy::am4(),
            ccx: ccx::init::Policy {
                cstates: CSTATES,
                ..Default::default()
            },
            dxio: dxio::DxioPolicy::new(silicon),
        },
        fch: fch::FCH,
        power,
        links: links::LINKS,
        chipset: chipset::CHIPSET,
    }
}

/// The configuration with a Matisse CPU.
pub fn matisse() -> Config {
    config(Silicon::Mts, power::matisse())
}

/// The configuration with a Vermeer CPU.
pub fn vermeer() -> Config {
    config(Silicon::Vmr, power::vermeer())
}

pub struct Board;
impl fstart_platform_amd::board::Board for Board {
    const NAME: &'static str = "MSI MS-7B90";
    const SOCS: &'static [SocId] = &[SocId::Matisse, SocId::Vermeer];
    /// Sixteen cores of two threads.
    const MAX_CPUS: u16 = 32;
    const OPTION_SETS: &'static [&'static dyn fstart_options::Describe] = &[&options::OPTIONS];

    fn acpi_board() -> fstart_platform_amd::acpi::Board {
        superio::acpi()
    }
}
