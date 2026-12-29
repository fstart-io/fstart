// SPDX-License-Identifier: MIT OR Apache-2.0
//! The blocks the PCHs with a sideband register window (PCR) have in common,
//! from Sunrise Point on. What is particular to one PCH is in its module, which
//! chooses the blocks. The older PCHs and ICHs are in [`crate::southbridge`].

pub mod gpio;
pub mod irq;
pub mod lpc;
pub mod pcr;
pub mod pmc;
pub mod pmio;
pub mod power_state;
pub mod smi;
pub mod spi;
pub mod tco;

/// Which package a PCH comes in: they number ports, pads and lanes differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// On the board, next to the processor.
    H,
    /// On the processor's package.
    Lp,
}
