//! The client I/O die's PSP lifecycle and command data. The C2P transport,
//! polling and retained buffer ownership are shared with the other variants.

use fstart_core::services::Timer;
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

use super::boot::{self, sent};
use super::command::{P2C_BUFFER_SIZE, PspCapsQuery, QueryCaps, SmmInfo};
use super::{C2pTransport, Command, Mailbox, PspError, Session, Storage, Variant};

/// One boot's client C2P session, with the buffer retained until reset.
pub struct Psp<T>(Session<T>);

/// Capability words the client PEIM reads on cold boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub psp: u32,
    pub ftpm: u32,
}

impl<T: C2pTransport> Psp<T> {
    pub fn new(transport: T, storage: &'static mut Storage) -> Result<Self, PspError> {
        Session::new(Mailbox::new(transport, Variant::Client), storage).map(Self)
    }

    /// Early PEI queries (27h and 05h), both with a 0x0c-byte buffer.
    pub fn query(&mut self, timer: &impl Timer) -> Result<Capabilities, (&'static str, PspError)> {
        let psp_caps = self
            .0
            .send_optional(timer, PspCapsQuery::default())
            .map_err(|error| (PspCapsQuery::NAME, error))?;
        let ftpm_caps = self
            .0
            .send_optional(timer, QueryCaps::default())
            .map_err(|error| (QueryCaps::NAME, error))?;
        Ok(Capabilities {
            psp: psp_caps.request.capabilities,
            ftpm: ftpm_caps.request.capabilities,
        })
    }

    /// Send the vendor's enabled EndOfPei SetConfig. The board controls
    /// whether to call this, corresponding to PEI PCD 0x3d9.
    pub fn end_of_pei(&mut self, timer: &impl Timer) -> Result<(), (&'static str, PspError)> {
        sent(self.0.send_optional(timer, EndOfPeiConfig::REQUEST))
    }

    /// Give the PSP the prepared IVRS before publishing it.
    pub fn send_ivrs(
        &mut self,
        timer: &impl Timer,
        ivrs: Ivrs,
    ) -> Result<(), (&'static str, PspError)> {
        sent(self.0.send_optional(timer, ivrs))
    }

    /// Send LockDFReg after the SMM handler registered its buffers and
    /// the last DF write completed.
    pub fn lock_df(&mut self, timer: &impl Timer) -> Result<(), (&'static str, PspError)> {
        boot::lock_df(&mut self.0, timer)
    }

    /// Client ReadyToBoot sends BootDone alone.
    ///
    /// # Safety
    /// The firmware is done with the CPUs and SMM is locked.
    pub unsafe fn ready_to_boot(
        &mut self,
        timer: &impl Timer,
    ) -> Result<(), (&'static str, PspError)> {
        // SAFETY: the caller's contract. Client has no DRTM or TPM command here.
        unsafe { boot::ready_to_boot(&mut self.0, timer, false) }
    }
}

/// Format SmmInfo for the client PSP (AmdPspP2CmboxV2Ssp RVA 0x2018).
/// The SMM handler passes the raw SMM mask and a two-page P2C region; the
/// SMI descriptors and flag keep their shared layout. The five unused
/// descriptors are zero. Register using the retained C2P page from SMM,
/// without setting the flag on the registration command itself.
pub fn smm_info(info: SmmInfo) -> SmmInfo {
    SmmInfo {
        p2c_size: P2C_BUFFER_SIZE,
        reserved: Default::default(),
        ..info
    }
}

/// EndOfPei SetConfig (0x5d), as sent by MSI AmdPspPeiV2Ssp
/// b0649250-512b-41ab-8608-fe0757311b8b VA 0x09e6eb17/0x09e70a6f.
/// The vendor's configuration ID 1 takes `[1, 0, 0, 0]`; its effect
/// inside PSP firmware is not disclosed by the x86 code.
#[derive(Debug, Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
struct EndOfPeiConfig {
    id: u32,
    args: [u32; 4],
}

impl EndOfPeiConfig {
    const REQUEST: Self = Self {
        id: 1,
        args: [1, 0, 0, 0],
    };
}

impl Command for EndOfPeiConfig {
    const ID: u8 = 0x5d;
    const NAME: &'static str = "SetConfig";

    fn supported(generation: Variant) -> bool {
        generation == Variant::Client
    }
}

/// SendIvrsAcpiTable (0x3f), sent after constructing the table and before
/// publishing it. MSI AmdNbioIOMMUDxe 41ef54ad-e2ca-4433-fd27-d9caca621eae
/// RVA 0x1739 and 0x5198 pass the table physical address and its byte count.
#[derive(Debug, Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
pub struct Ivrs {
    address_low: u32,
    address_high: u32,
    length: u32,
}

impl Ivrs {
    /// # Safety
    /// The complete, checksummed IVRS is visible to the PSP at `address`
    /// and will remain there for the boot even if the request times out.
    pub const unsafe fn new(address: u64, length: u32) -> Self {
        Self {
            address_low: address as u32,
            address_high: (address >> 32) as u32,
            length,
        }
    }
}

impl Command for Ivrs {
    const ID: u8 = 0x3f;
    const NAME: &'static str = "SendIvrsAcpiTable";

    fn supported(generation: Variant) -> bool {
        generation == Variant::Client
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::psp::mailbox::model::Model;
    use fstart_core::services::ManualTimer;

    const READY: u32 = 0x8000_0000;

    #[test]
    fn msi_client_cold_boot_c2p_phases() {
        use std::{cell::RefCell, rc::Rc};

        // The observed PEI, enumeration-complete and ReadyToBoot commands.
        // SmmInfo and SendIvrsAcpiTable use buffers owned by other callers.
        let payloads = Rc::new(RefCell::new(Vec::new()));
        let seen = payloads.clone();
        let model = Model::new(READY, move |id, ptr| {
            // SAFETY: the session passed its aligned storage to the mailbox.
            let read = |offset| unsafe { fstart_core::mmio::read32((ptr + offset) as *const u32) };
            let size = read(0);
            let body = (8..u64::from(size))
                .step_by(4)
                .map(read)
                .collect::<Vec<_>>();
            seen.borrow_mut().push((id, size, body));
            if id == 0x27 {
                // SAFETY: this command's result word is in the session buffer.
                unsafe { fstart_core::mmio::write32((ptr + 8) as *mut u32, 3) };
            }
            0
        });
        let storage = std::boxed::Box::leak(std::boxed::Box::new(Storage::new()));
        let mailbox = Mailbox::new(&model, Variant::Client).with_timeout(100);
        let mut psp = Psp(Session::new(mailbox, storage).unwrap());
        let timer = ManualTimer::new();
        assert_eq!(psp.query(&timer).unwrap(), Capabilities { psp: 3, ftpm: 0 });
        psp.end_of_pei(&timer).unwrap();
        psp.lock_df(&timer).unwrap();
        // SAFETY: the model has no active CPUs or open SMRAM.
        unsafe { psp.ready_to_boot(&timer) }.unwrap();
        assert_eq!(
            payloads.borrow().as_slice(),
            &[
                (0x27, 0x0c, vec![0]),
                (0x05, 0x0c, vec![0]),
                (0x5d, 0x1c, vec![1, 1, 0, 0, 0]),
                (0x1b, 8, vec![]),
                (0x06, 8, vec![]),
            ]
        );
    }
}
