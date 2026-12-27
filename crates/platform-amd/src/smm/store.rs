// SPDX-License-Identifier: MIT OR Apache-2.0
//! Writes to the settings store while the flash is locked, for every SoC
//! that locks it.
//!
//! The FCH refuses write enables for the whole part or not at all
//! (`fch::spi`), and only SMM can lift that. So the SMM handler writes this
//! one region for normal mode. It cannot tell the firmware from the OS: both
//! can write the variables, neither the firmware.

use fstart_core::mmio::MmioReadWrite;
#[cfg(feature = "smm")]
use fstart_driver_amd::fch::spi::{Extent, smm::Error};
use tock_registers::interfaces::{Readable, Writeable};
use tock_registers::register_structs;

/// The most one request programs.
const CHUNK: usize = 0x800;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
enum Operation {
    Program = 1,
    /// Erase one sector.
    Erase = 2,
    /// Only give normal mode back the engine's reads.
    Open = 3,
}

register_structs! {
    /// One write, in RAM the OS keeps reserved. The offset counts from the
    /// start of the store.
    pub(crate) Request {
        (0x00 => status: MmioReadWrite<u32>),
        (0x04 => operation: MmioReadWrite<u32>),
        (0x08 => offset: MmioReadWrite<u32>),
        (0x0c => length: MmioReadWrite<u32>),
        (0x10 => data: [MmioReadWrite<u8>; CHUNK]),
        (0x810 => @END),
    }
}

// SAFETY: the BSP fills it in and waits for the handler, which runs alone.
unsafe impl Sync for Request {}

/// The request at `address`, the same for the stage and the handler.
///
/// # Safety
/// Identity-mapped RAM that is reserved for good and holds nothing else.
pub(crate) unsafe fn request(address: u64) -> &'static Request {
    // SAFETY: the caller's contract; every access is volatile.
    unsafe { &*(address as *const Request) }
}

#[cfg(feature = "smm")]
impl Request {
    /// The operation, its offset and its bytes, if it stays in `extent`.
    /// Reads each field once: what is checked is what is used. `held`: every
    /// CPU is in the handler, so none can use the flash while it is open.
    fn accept(
        &self,
        extent: Extent,
        held: bool,
    ) -> Result<(Operation, u32, &[MmioReadWrite<u8>]), Error> {
        use fstart_driver_amd::fch::spi::ERASE_SIZE;
        if !held {
            return Err(Error::Timeout);
        }
        let operation = self.operation.get();
        let operation = [Operation::Program, Operation::Erase, Operation::Open]
            .into_iter()
            .find(|&known| known as u32 == operation)
            .ok_or(Error::InvalidRange)?;
        let offset = self.offset.get();
        let bytes = (self.data)
            .get(..self.length.get() as usize)
            .ok_or(Error::InvalidRange)?;
        let length = match operation {
            Operation::Erase if !offset.is_multiple_of(ERASE_SIZE) => {
                return Err(Error::InvalidRange);
            }
            Operation::Erase => ERASE_SIZE as usize,
            Operation::Program | Operation::Open => bytes.len(),
        };
        (extent.address(offset, length)).map_err(|_| Error::InvalidRange)?;
        Ok((operation, offset, bytes))
    }
}

/// The SMM side: run the request on the store at `extent`.
#[cfg(feature = "smm")]
pub(crate) fn serve(
    request: &Request,
    extent: Extent,
    timer: fstart_driver_amd::ccx::tsc::Tsc,
    held: bool,
) {
    use fstart_driver_amd::fch::spi::smm::{SmmFlash, SmmSpi};
    use fstart_driver_amd::fch::spi::{ERASE_SIZE, PROGRAM_CHUNK};

    let run = || {
        let (operation, offset, cells) = request.accept(extent, held)?;
        // SAFETY: SPI100 is decoded at its fixed base; all CPUs are here; the
        // store is reserved for the variables.
        let flash = unsafe { SmmFlash::in_any_mode(SmmSpi::new(timer)?, extent) }?;
        match operation {
            Operation::Open => Ok(()),
            Operation::Erase => flash.erase(offset, ERASE_SIZE),
            Operation::Program => {
                let mut bytes = [0; PROGRAM_CHUNK];
                for (at, cells) in (offset..)
                    .step_by(PROGRAM_CHUNK)
                    .zip(cells.chunks(PROGRAM_CHUNK))
                {
                    for (byte, cell) in bytes.iter_mut().zip(cells) {
                        *byte = cell.get();
                    }
                    let bytes = bytes.get(..cells.len()).ok_or(Error::InvalidRange)?;
                    flash.program(at, bytes)?;
                }
                Ok(())
            }
        }
    };
    request.status.set(match run() {
        Ok(()) => 0,
        Err(error) => super::status::FAILED | error as u32,
    });
}

#[cfg(any(
    test,
    all(feature = "bundle", target_os = "none", feature = "payload-uefi")
))]
impl Request {
    fn fill(&self, operation: Operation, offset: u32, bytes: &[u8]) {
        self.status.set(super::status::NOT_SENT);
        self.operation.set(operation as u32);
        self.offset.set(offset);
        self.length.set(bytes.len() as u32);
        for (cell, &byte) in self.data.iter().zip(bytes) {
            cell.set(byte);
        }
    }
}

#[cfg(all(feature = "bundle", target_os = "none", feature = "payload-uefi"))]
pub(crate) use normal::{Store, open};

#[cfg(all(feature = "bundle", target_os = "none", feature = "payload-uefi"))]
mod normal {
    use super::*;
    use crate::silicon::hw::{Tsc, primary_fch};
    use fstart_core::services::{FlashRegion, ServiceError};
    use fstart_driver_amd::fch::{FchHw, smi, spi};

    /// The settings store for the payload: written directly until the flash
    /// is locked, then by the SMM handler.
    pub(crate) struct Store {
        pub flash: spi::flash::Flash<Tsc>,
        pub request: &'static Request,
        pub timer: Tsc,
    }

    /// Before the first use of the engine: end what an OS before a CPU-only
    /// reset did to its reads.
    pub(crate) fn open(request: &Request, timer: Tsc) {
        if spi::reads_locked(&primary_fch(timer)) {
            // The flash probe finds out if this failed.
            let _ = ask(request, timer, Operation::Open, 0, &[]);
        }
    }

    fn ask(
        request: &Request,
        timer: Tsc,
        operation: Operation,
        offset: u32,
        bytes: &[u8],
    ) -> Result<(), ServiceError> {
        use crate::smm::{status, sw};
        request.fill(operation, offset, bytes);
        smi::software_smi(primary_fch(timer).io(), sw::STORE);
        match status::wait(&timer, || request.status.get()) {
            0 => Ok(()),
            status => {
                fstart_log::error!("settings store: SMM status {:#x}", status);
                Err(ServiceError::HardwareError)
            }
        }
    }

    impl Store {
        fn locked(&self) -> bool {
            spi::writes_locked(&primary_fch(self.timer))
        }
    }

    impl FlashRegion for Store {
        fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), ServiceError> {
            self.flash.read(offset, bytes)
        }

        fn program(&mut self, offset: u32, bytes: &[u8]) -> Result<(), ServiceError> {
            if !self.locked() {
                return self.flash.program(offset, bytes);
            }
            self.flash.extent().address(offset, bytes.len())?;
            (offset..)
                .step_by(CHUNK)
                .zip(bytes.chunks(CHUNK))
                .try_for_each(|(at, bytes)| {
                    ask(self.request, self.timer, Operation::Program, at, bytes)
                })
        }

        fn erase(&mut self, offset: u32, length: u32) -> Result<(), ServiceError> {
            if !self.locked() {
                return self.flash.erase(offset, length);
            }
            self.flash.extent().address(offset, length as usize)?;
            if !(offset | length).is_multiple_of(spi::ERASE_SIZE) {
                return Err(ServiceError::InvalidParam);
            }
            (offset..offset + length)
                .step_by(spi::ERASE_SIZE as usize)
                .try_for_each(|at| ask(self.request, self.timer, Operation::Erase, at, &[]))
        }
    }
}

#[cfg(all(test, feature = "smm"))]
mod tests {
    use super::*;
    use crate::sp3::layout::NVRAM;

    /// The handler against requests the stage fills in, on SP3's store, then
    /// with one field as the OS could change it.
    #[test]
    fn the_handler_refuses_what_is_not_one_write_of_the_store() {
        let extent = Extent {
            offset: NVRAM.offset,
            size: NVRAM.size,
        };
        let ram = std::boxed::Box::leak(std::boxed::Box::new(
            [0u32; size_of::<Request>().div_ceil(4)],
        ));
        // SAFETY: nothing else uses the box.
        let request = unsafe { request(ram.as_mut_ptr() as u64) };
        let accept = |held| {
            (request.accept(extent, held)).map(|(operation, at, bytes)| {
                (
                    operation,
                    at,
                    bytes.iter().map(|b| b.get()).collect::<std::vec::Vec<_>>(),
                )
            })
        };
        let last = extent.size - 4;
        request.fill(Operation::Program, last, b"abcd");
        assert_eq!(
            accept(true),
            Ok((Operation::Program, last, b"abcd".to_vec()))
        );
        assert_eq!(accept(false), Err(Error::Timeout), "another CPU runs");

        for (what, offset, length) in [
            ("past the store", last + 1, 4),
            ("wraps around", u32::MAX - 1, 4),
            ("longer than the request", 0, CHUNK as u32 + 1),
        ] {
            request.offset.set(offset);
            request.length.set(length);
            assert_eq!(accept(true), Err(Error::InvalidRange), "{what}");
        }

        request.fill(Operation::Erase, 0x1000, &[]);
        assert_eq!(accept(true), Ok((Operation::Erase, 0x1000, Vec::new())));
        request.offset.set(0x1004);
        assert_eq!(accept(true), Err(Error::InvalidRange), "inside a sector");
        request.offset.set(extent.size);
        assert_eq!(accept(true), Err(Error::InvalidRange), "the next sector");
        request.offset.set(0);
        request.operation.set(0);
        assert_eq!(accept(true), Err(Error::InvalidRange), "no operation");
    }
}
