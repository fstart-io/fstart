// SPDX-License-Identifier: MIT OR Apache-2.0
//! The address decoder of a socket: where accesses to 0xc0000-0xfffff go, the
//! PAM registers. Out of reset they go to the PCH, which cannot take the
//! write-back of a cached line and hangs the system.

use crate::xeon_sp::{Access, Error, SocketId};
use fstart_pci::ecam::EcamDevice;
use tock_registers::{
    interfaces::{Readable, Writeable},
    register_bitfields,
};

register_bitfields![u32,
    /// `PAM0123`, offset 0x40 (32-bit): each field a segment by its address,
    /// [`READ`] and [`WRITE`] to DRAM.
    Pam0123 [
        LOCK OFFSET(0) NUMBITS(1) [],
        F0000 OFFSET(4) NUMBITS(2) [],
        C0000 OFFSET(8) NUMBITS(2) [],
        C4000 OFFSET(12) NUMBITS(2) [],
        C8000 OFFSET(16) NUMBITS(2) [],
        CC000 OFFSET(20) NUMBITS(2) [],
        D0000 OFFSET(24) NUMBITS(2) [],
        D4000 OFFSET(28) NUMBITS(2) []
    ],
    /// `PAM456`, offset 0x44 (32-bit), as [`Pam0123`].
    Pam456 [
        D8000 OFFSET(0) NUMBITS(2) [],
        DC000 OFFSET(4) NUMBITS(2) [],
        E0000 OFFSET(8) NUMBITS(2) [],
        E4000 OFFSET(12) NUMBITS(2) [],
        E8000 OFFSET(16) NUMBITS(2) [],
        EC000 OFFSET(20) NUMBITS(2) []
    ]
];

const SEGMENTS: core::ops::Range<usize> = 0xc_0000..0x10_0000;
const READ: u32 = 1;
const WRITE: u32 = 2;

#[derive(Debug)]
pub(super) struct AddressDecoder {
    pub(super) socket: SocketId,
    pub(super) device: EcamDevice,
}

/// Write back what is still in the cache of the segments, before
/// [`AddressDecoder::lock`].
///
/// # Safety
/// The segments are DRAM and the other processors are parked.
pub(super) unsafe fn flush() {
    // SAFETY: the caller's contract.
    unsafe {
        fstart_arch::x86::writeback_cache_range(
            core::ptr::with_exposed_provenance(SEGMENTS.start),
            SEGMENTS.len(),
        );
    }
}

impl AddressDecoder {
    /// Send the segments to DRAM.
    pub(super) fn open(&self) -> Result<(), Error> {
        self.route(Access::ReadWrite, false)
    }

    /// Leave `access` to the segments until the next reset.
    pub(super) fn lock(&self, access: Access) -> Result<(), Error> {
        self.route(access, true)
    }

    fn route(&self, access: Access, lock: bool) -> Result<(), Error> {
        let to = match access {
            Access::ReadWrite => READ | WRITE,
            Access::ReadOnly => READ,
        };
        let low = Pam0123::F0000.val(to)
            + Pam0123::C0000.val(to)
            + Pam0123::C4000.val(to)
            + Pam0123::C8000.val(to)
            + Pam0123::CC000.val(to)
            + Pam0123::D0000.val(to)
            + Pam0123::D4000.val(to)
            + Pam0123::LOCK.val(lock.into());
        let high = Pam456::D8000.val(to)
            + Pam456::DC000.val(to)
            + Pam456::E0000.val(to)
            + Pam456::E4000.val(to)
            + Pam456::E8000.val(to)
            + Pam456::EC000.val(to);
        // SAFETY: the socket's address decoder, which only the BSP programs.
        let (pam0123, pam456) = unsafe {
            (
                self.device.register::<u32, Pam0123::Register>(0x40),
                self.device.register::<u32, Pam456::Register>(0x44),
            )
        };
        // The lock covers both registers.
        pam456.write(high);
        pam0123.write(low);
        if !pam456.matches_all(high) || !pam0123.matches_all(low) {
            fstart_log::error!("socket {}: 0xc0000-0xfffff is not DRAM", self.socket);
            return Err(Error::Shadow);
        }
        Ok(())
    }
}
