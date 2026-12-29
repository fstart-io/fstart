// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2020 - 2021, Ampere Computing LLC. All rights reserved.

//! The part of the boot flash set aside for UEFI variables. Only TF-A's
//! management mode reaches the flash. From edk2-platforms AmpereAltraPkg
//! `FlashLib` and `FlashFvbDxe`.

use super::mm::{self, Destination, Mm, Request, Source};
use alloc::boxed::Box;
use fstart_core::services::{FlashRegion, ServiceError};
use uguid::{Guid, guid};
use zerocopy::little_endian::U64;
use zerocopy::{FromBytes, Immutable, IntoBytes};

const SPI_NOR: Guid = guid!("c8d76438-4d3c-4bea-bf86-926b8307a239");

/// What the flash erases at once.
pub const ERASE_SIZE: u32 = 0x1_0000;
/// The most EDK2 reads or writes at once.
const TRANSFER_SIZE: usize = 0x4000;

/// Where is the flash for UEFI variables?
#[repr(C)]
#[derive(IntoBytes, Immutable)]
struct FindArea;

#[repr(C)]
#[derive(FromBytes)]
struct Area {
    base: U64,
    size: U64,
}

// SAFETY: `MM_SPINOR_FUNC_GET_NVRAM_INFO` accesses no memory.
unsafe impl Request for FindArea {
    const SERVICE: Guid = SPI_NOR;
    const FUNCTION: u64 = 4;
    type Reply = Area;
}

#[repr(C)]
#[derive(IntoBytes, Immutable)]
struct Read<'a> {
    address: U64,
    to: Destination<'a>,
}

// SAFETY: `MM_SPINOR_FUNC_READ` fills `to` and accesses nothing else.
unsafe impl Request for Read<'_> {
    const SERVICE: Guid = SPI_NOR;
    const FUNCTION: u64 = 1;
    type Reply = ();
}

#[repr(C)]
#[derive(IntoBytes, Immutable)]
struct Write<'a> {
    address: U64,
    from: Source<'a>,
}

// SAFETY: `MM_SPINOR_FUNC_WRITE` reads `from` and accesses nothing else.
unsafe impl Request for Write<'_> {
    const SERVICE: Guid = SPI_NOR;
    const FUNCTION: u64 = 2;
    type Reply = ();
}

#[repr(C)]
#[derive(IntoBytes, Immutable)]
struct Erase {
    address: U64,
    length: U64,
}

// SAFETY: `MM_SPINOR_FUNC_ERASE` accesses no memory.
unsafe impl Request for Erase {
    const SERVICE: Guid = SPI_NOR;
    const FUNCTION: u64 = 3;
    type Reply = ();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ufmt::derive::uDebug)]
pub enum Error {
    Mm(mm::Error),
    /// The area has no whole erase block, does not start at one, or is larger
    /// than an address can tell.
    Area {
        base: u64,
        size: u64,
    },
}

/// The flash TF-A sets aside for UEFI variables.
pub struct VariableArea {
    mm: Mm,
    base: u64,
    size: u32,
    /// Data on its way. TF-A does not take it from the MM buffer.
    transfer: Box<[u8; TRANSFER_SIZE]>,
}

impl VariableArea {
    /// Ask TF-A where it is.
    pub fn find(mut mm: Mm) -> Result<Self, Error> {
        let area = mm.call(FindArea).map_err(Error::Mm)?;
        let (base, size) = (area.base.get(), area.size.get());
        let invalid = Error::Area { base, size };
        let flash = u32::try_from(size).map_err(|_| invalid)?;
        // This covers the build ID the vendor's UEFI keeps behind its variables.
        // If that UEFI returns and does not find the ID, it resets them.
        let blocks = flash - flash % ERASE_SIZE;
        if blocks == 0
            || !base.is_multiple_of(ERASE_SIZE.into())
            || base.checked_add(size).is_none()
        {
            return Err(invalid);
        }
        Ok(Self {
            mm,
            base,
            size: blocks,
            transfer: Box::new([0; TRANSFER_SIZE]),
        })
    }

    pub fn base(&self) -> u64 {
        self.base
    }

    pub fn size(&self) -> u32 {
        self.size
    }

    /// The flash address of `offset`, if `length` bytes from there are in the
    /// area.
    fn address(&self, offset: u32, length: usize) -> Result<u64, ServiceError> {
        let end = u32::try_from(length)
            .ok()
            .and_then(|length| offset.checked_add(length));
        match end {
            Some(end) if end <= self.size => Ok(self.base + u64::from(offset)),
            _ => Err(ServiceError::InvalidParam),
        }
    }
}

fn failed(address: u64) -> impl Fn(mm::Error) -> ServiceError {
    move |error| {
        fstart_log::error!("ac01: flash at {}: {:?}", fstart_log::Hex(address), error);
        ServiceError::HardwareError
    }
}

impl FlashRegion for VariableArea {
    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), ServiceError> {
        let addresses = (self.address(offset, bytes.len())?..).step_by(TRANSFER_SIZE);
        for (chunk, address) in bytes.chunks_mut(TRANSFER_SIZE).zip(addresses) {
            let transfer = &mut self.transfer[..chunk.len()];
            let request = Read {
                address: address.into(),
                to: Destination::new(transfer),
            };
            self.mm.call(request).map_err(failed(address))?;
            chunk.copy_from_slice(transfer);
        }
        Ok(())
    }

    fn program(&mut self, offset: u32, bytes: &[u8]) -> Result<(), ServiceError> {
        let addresses = (self.address(offset, bytes.len())?..).step_by(TRANSFER_SIZE);
        for (chunk, address) in bytes.chunks(TRANSFER_SIZE).zip(addresses) {
            let transfer = &mut self.transfer[..chunk.len()];
            transfer.copy_from_slice(chunk);
            let request = Write {
                address: address.into(),
                from: Source::new(transfer),
            };
            self.mm.call(request).map_err(failed(address))?;
        }
        Ok(())
    }

    fn erase(&mut self, offset: u32, length: u32) -> Result<(), ServiceError> {
        if !offset.is_multiple_of(ERASE_SIZE) || !length.is_multiple_of(ERASE_SIZE) {
            return Err(ServiceError::InvalidParam);
        }
        let address = self.address(offset, length as usize)?;
        // TF-A is not asked to erase nothing: EDK2 never does.
        if length == 0 {
            return Ok(());
        }
        let request = Erase {
            address: address.into(),
            length: u64::from(length).into(),
        };
        self.mm.call(request).map_err(failed(address))
    }
}
