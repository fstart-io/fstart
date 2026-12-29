// SPDX-License-Identifier: MIT OR Apache-2.0
//! Vendor CCX reset MSR tables per silicon generation.
use super::table::Record;
use crate::cpu::Silicon;

pub mod brh;
pub mod gn;
mod mts;
pub mod phx;
pub mod rs;
pub mod ssp;
mod vmr;
pub mod zp;

pub const fn records(silicon: Silicon) -> &'static [Record] {
    match silicon {
        Silicon::Zp => zp::RECORDS,
        Silicon::Ssp => ssp::RECORDS,
        Silicon::Gn => gn::RECORDS,
        Silicon::Mts => mts::RECORDS,
        Silicon::Vmr => vmr::RECORDS,
    }
}
