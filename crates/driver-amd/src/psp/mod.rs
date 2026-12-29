// SPDX-License-Identifier: MIT OR Apache-2.0
//! AMD PSP (MP0) C2P/P2C mailboxes, command buffers, fTPM, RAS, and EINJ.

pub mod boot;
pub mod client;
pub mod command;
pub mod einj;
pub mod ftpm;
pub mod mailbox;
pub mod p2c;
pub mod ras;

pub use command::{C2pBuffer, Command};
pub use mailbox::{
    C2pTransport, Flags, Mailbox, MmioTransport, PspError, Session, SmnTransport, Storage,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    /// The ZP die: Zeppelin and Naples.
    Zp,
    /// Raven and Picasso.
    Rv,
    /// Rome.
    Ssp,
    /// Milan.
    Gn,
    /// Client I/O die PSP, shared by Matisse and Vermeer.
    Client,
}

/// The PSP MMIO bases of all dies, 0 where the BAR isn't enabled, for the
/// per-CPU init (Zeppelin's `CpuPolicy::psp_bars`).
/// The APs can't use SMN in parallel, so the BSP reads them before MP init.
pub fn bars<S: crate::soc::Soc, P: fstart_pci::ConfigRegionAccess + Copy, const N: usize>(
    dies: &[crate::df::Die<S, P>],
) -> [u32; N] {
    let mut bars = [0; N];
    bars.iter_mut().zip(dies).for_each(|(slot, die)| {
        *slot = crate::nbio::iohc::PSP_BAR
            .base_below_4g(&die.smn())
            .unwrap_or(0)
    });
    bars
}
