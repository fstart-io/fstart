// SPDX-License-Identifier: MIT OR Apache-2.0
//! Who may use the SPI100 command engine: the claim that the stage's
//! [`super::flash`] and the SMM handler's [`super::smm`] both hold around
//! their commands.
//!
//! The PSP and the fingerprint controller share the flash part with x86.
//! Each owner has a bit in `SPI_MISC_CNTRL`, and the hardware denies x86's
//! while another is set, so a claim counts only once it reads back. x86's
//! bit also keeps the stage and the SMM handler apart: whoever finds it set
//! waits (the stage) or answers "busy" (SMM).
//!
//! An FCH without these bits (the client Huashan: MSI's P2C handler reads
//! them on Raven and Picasso only, AmdPspP2CmboxV2Ssp 0x29cc) leaves the
//! PSP's SMI to keep the two apart ([`super::Sharing::Deferred`]).

use fstart_core::mmio::{MmioReadOnly, MmioReadWrite};
use tock_registers::{
    LocalRegisterCopy,
    interfaces::{ReadWriteable, Readable},
};

use super::{MiscCntrl, SPI_BASE, Status};

fn misc_cntrl() -> &'static MmioReadWrite<u16, MiscCntrl::Register> {
    // SAFETY: the claims' contract: the FCH decodes SPI100 at `SPI_BASE`.
    unsafe { &*((SPI_BASE + 0xfc) as *const MmioReadWrite<u16, MiscCntrl::Register>) }
}

/// The engine still runs a command: one whose user gave up on it.
pub(super) fn running() -> bool {
    // SAFETY: as in `misc_cntrl`.
    let status = unsafe { &*((SPI_BASE + 0x4c) as *const MmioReadOnly<u32, Status::Register>) };
    status.is_set(Status::BUSY)
}

fn others_own(owners: LocalRegisterCopy<u16, MiscCntrl::Register>) -> bool {
    owners.is_set(MiscCntrl::BIOS_LOCKED)
        || owners.is_set(MiscCntrl::PSP_OWNS)
        || owners.is_set(MiscCntrl::HFP_OWNS)
}

/// x86 owns the SPI100 command engine until this drops.
pub(super) struct Semaphore(());

impl Semaphore {
    /// Try to claim the engine: `None` while another controller or other
    /// x86 code has it, or it still runs a command.
    ///
    /// # Safety
    /// The FCH decodes SPI100 at [`SPI_BASE`], and all x86 code that uses
    /// the engine claims it here.
    pub(super) unsafe fn try_new() -> Option<Self> {
        let register = misc_cntrl();
        let owners = register.extract();
        if owners.is_set(MiscCntrl::HBIOS_OWNS) || others_own(owners) {
            return None;
        }
        register.modify(MiscCntrl::HBIOS_OWNS::SET);
        let owners = register.extract();
        if owners.is_set(MiscCntrl::HBIOS_OWNS) && !others_own(owners) && !running() {
            return Some(Self(()));
        }
        register.modify(MiscCntrl::HBIOS_OWNS::CLEAR);
        None
    }
}

impl Drop for Semaphore {
    fn drop(&mut self) {
        misc_cntrl().modify(MiscCntrl::HBIOS_OWNS::CLEAR);
    }
}
