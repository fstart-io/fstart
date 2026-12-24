//! Reset, Env and Late tasks for Taishan/Huashan, with their die deltas.
//!
//! Order on the primary SP3 FCH (FCH_SP3 §2.1):
//!
//! 1. PEI reset: [`reset::prelim`], [`reset::ab_bar`], [`crate::fch::spi::reset`],
//!    [`reset::hw_acpi`], SATA reset (`taishan::die_sata` / `huashan::sata`),
//!    [`crate::fch::lpc::reset`], [`reset::espi`], USB reset (`taishan::die_usb` /
//!    `huashan::usb`);
//! 2. DXE env: [`env::hw_acpi_pre`], [`env::hw_acpi`], [`crate::fch::lpc::env`],
//!    [`env::sd`], SATA env, (ZP) xGbE, [`crate::fch::alink::clock_gating`];
//! 3. late (ReadyToBoot): SATA late, [`late::hw_acpi`], (Milan) the D2 SW SMI;
//! 4. SMM: [`crate::fch::sx`].

pub mod env;
pub mod late;
pub mod reset;

use super::{Huashan, Sp3};
use crate::window::Op;

pub(crate) fn acpi_mmio_table(version: Sp3) -> &'static [Op] {
    match version {
        Sp3::Zp => super::tables::ACPI_MMIO_NAPLES,
        Sp3::Huashan(Huashan::Ssp) => super::tables::ACPI_MMIO_ROME,
        Sp3::Huashan(Huashan::Gn) => super::tables::ACPI_MMIO_MILAN,
    }
}

pub(crate) fn sci_map(version: Sp3) -> &'static [Op] {
    match version {
        Sp3::Zp => super::tables::SCI_MAP_NAPLES,
        Sp3::Huashan(Huashan::Ssp) => super::tables::SCI_MAP_ROME,
        Sp3::Huashan(Huashan::Gn) => super::tables::SCI_MAP_MILAN,
    }
}
