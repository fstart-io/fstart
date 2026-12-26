// SPDX-License-Identifier: MIT OR Apache-2.0
//! One reserved region of the boot flash through the SPI100 command engine
//! (rflasher's `amd_spi100` controller and SPI25 protocol), for data
//! firmware keeps across boots.
//!
//! The region is bound at construction ([`Extent`]); every access is
//! checked against it. Reads go through the command engine too, not the
//! ROM windows: those may serve stale lines after a write.
//!
//! A part larger than 16 MiB may be in 4-byte address mode (the PSP puts
//! the S8030's 32 MiB part there), where every legacy opcode takes four
//! address bytes. [`Flash::new`] reads a range the caller has from the ROM
//! window with 3- and with 4-byte addresses and uses whichever returns the
//! same bytes; if neither does, the region stays read-only.

use core::cell::Cell;

use core::future::Future;
use core::pin::pin;
use core::task::{Context, Poll, Waker};

use fstart_core::services::{FlashRegion, ServiceError};
use rflasher_core::protocol::{self as spi25, CommandAddressing};
use rflasher_core::spi::{SpiCommand, opcodes};
use rflasher_internal::controller::Controller;
use rflasher_internal::{
    HostAccess, InternalError, MmioAccess, PciAddress, PciConfigAccess, Spi100Controller,
};

use crate::fch::{
    SPI_BASE, acpimmio,
    smi::{self, Route, source},
};
use crate::window::{Mmio, Ports, Window};
use embedded_hal::delay::DelayNs;
use tock_registers::interfaces::Readable;

pub use super::{ERASE_SIZE, Extent};
use super::{
    LIMIT_3BYTE, PAGE_SIZE, PROGRAM_CHUNK, Rpmc, RpmcBusy, SPI100_SPEED, Sharing, Spi100Speed,
    SpiMode,
    bus::{self, Semaphore},
};
/// 4 KiB sector erase timing (flashprog): poll every 10 ms, give up at 1 s.
const ERASE_POLL_US: u32 = 10_000;
const ERASE_TIMEOUT_US: u32 = 1_000_000;

/// Run an rflasher operation. The SPI100 controller completes every
/// command before returning, so its futures never wait.
fn now<T>(operation: impl Future<Output = rflasher_core::Result<T>>) -> Result<T, ServiceError> {
    match pin!(operation).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => result.map_err(|_| ServiceError::HardwareError),
        Poll::Pending => Err(ServiceError::HardwareError),
    }
}
/// The SPI100 register window rflasher maps.
const WINDOW: usize = 0x100;

/// The SPI100 registers, forwarded to the canonical MMIO accessors.
#[derive(Clone, Copy)]
struct Registers;

impl Registers {
    fn at(offset: usize) -> usize {
        assert!(offset < WINDOW, "SPI100 register offset");
        SPI_BASE as usize + offset
    }
}

// SAFETY (all accessors): `Host::map_mmio` hands this out only for the
// SPI100 window at `SPI_BASE`, which the FCH decodes; `at` bounds offsets.
impl MmioAccess for Registers {
    fn read8(&self, offset: usize) -> u8 {
        unsafe { fstart_core::mmio::read8(Self::at(offset) as *const u8) }
    }
    fn read16(&self, offset: usize) -> u16 {
        unsafe { fstart_core::mmio::read16(Self::at(offset) as *const u16) }
    }
    fn read32(&self, offset: usize) -> u32 {
        unsafe { fstart_core::mmio::read32(Self::at(offset) as *const u32) }
    }
    fn write8(&self, offset: usize, value: u8) {
        unsafe { fstart_core::mmio::write8(Self::at(offset) as *mut u8, value) }
    }
    fn write16(&self, offset: usize, value: u16) {
        unsafe { fstart_core::mmio::write16(Self::at(offset) as *mut u16, value) }
    }
    fn write32(&self, offset: usize, value: u32) {
        unsafe { fstart_core::mmio::write32(Self::at(offset) as *mut u32, value) }
    }
}

/// rflasher's host: the SPI100 window and a delay. The SPI100 driver
/// needs no PCI config space.
struct Host<D> {
    delay: Cell<D>,
}

impl<D> PciConfigAccess for Host<D> {
    type Error = InternalError;
    fn read8(&self, _: PciAddress, _: u16) -> Result<u8, InternalError> {
        Err(InternalError::Io("no PCI access"))
    }
    fn read16(&self, _: PciAddress, _: u16) -> Result<u16, InternalError> {
        Err(InternalError::Io("no PCI access"))
    }
    fn read32(&self, _: PciAddress, _: u16) -> Result<u32, InternalError> {
        Err(InternalError::Io("no PCI access"))
    }
    fn write8(&self, _: PciAddress, _: u16, _: u8) -> Result<(), InternalError> {
        Err(InternalError::Io("no PCI access"))
    }
    fn write16(&self, _: PciAddress, _: u16, _: u16) -> Result<(), InternalError> {
        Err(InternalError::Io("no PCI access"))
    }
    fn write32(&self, _: PciAddress, _: u16, _: u32) -> Result<(), InternalError> {
        Err(InternalError::Io("no PCI access"))
    }
}

impl<D: DelayNs + Copy> HostAccess for Host<D> {
    type MmioRegion = Registers;
    unsafe fn map_mmio(&self, address: u64, size: usize) -> Result<Registers, InternalError> {
        if address != u64::from(SPI_BASE) || size > WINDOW {
            return Err(InternalError::Io("not the FCH SPI100 window"));
        }
        Ok(Registers)
    }
    fn delay_us(&self, us: u32) {
        let mut delay = self.delay.get();
        delay.delay_us(us);
    }
}

/// How long another controller may keep the engine before the stage gives
/// up: [`CLAIM_TRIES`] polls, [`CLAIM_POLL_US`] apart, one second.
const CLAIM_TRIES: u32 = 100_000;
const CLAIM_POLL_US: u32 = 10;

/// The stage has the engine until this drops.
enum Claim {
    /// Nobody else uses it.
    Sole,
    Semaphore {
        _held: Semaphore,
    },
    Deferral {
        _held: Deferral,
    },
}

/// The PSP's SMI is off until this drops. A request that came meanwhile
/// keeps its status and its trigger, and the handler gets it then.
struct Deferral {
    routed: bool,
}

impl Deferral {
    fn acpi() -> Mmio {
        // SAFETY: the FCH's ACPI MMIO block, decoded since the reset tasks.
        unsafe { Mmio::new(acpimmio::BASE as usize) }
    }

    fn new() -> Self {
        let acpi = Self::acpi();
        let routed = smi::is_routed_to_smi(&acpi, source::PSP);
        if routed {
            smi::set_route(&acpi, source::PSP, Route::Disabled);
            // The posted write is done before the first command.
            let _ = smi::is_routed_to_smi(&acpi, source::PSP);
        }
        Self { routed }
    }
}

impl Drop for Deferral {
    fn drop(&mut self) {
        let acpi = Self::acpi();
        if self.routed {
            smi::set_route(&acpi, source::PSP, Route::Smi);
            // Whether the FCH raises an SMI for a status it latched before
            // isn't documented, so ask for one.
            if smi::is_pending(&acpi, source::PSP) {
                // SAFETY: the SMI command port, which the handler serves.
                smi::software_smi(&unsafe { Ports::new() }, smi::sw::LOOK);
            }
        }
    }
}

/// Claim the engine for the stage, waiting for its other users.
///
/// # Safety
/// The FCH decodes SPI100 at [`SPI_BASE`], and `sharing` says how all
/// other code that uses the engine shares it.
unsafe fn claim(sharing: Sharing, mut delay: impl DelayNs) -> Result<Claim, ServiceError> {
    match sharing {
        Sharing::Exclusive => Ok(Claim::Sole),
        Sharing::Deferred => {
            let _held = Deferral::new();
            // A command the handler gave up on may still run.
            (0..CLAIM_TRIES)
                .any(|_| {
                    let running = bus::running();
                    if running {
                        delay.delay_us(CLAIM_POLL_US);
                    }
                    !running
                })
                .then_some(Claim::Deferral { _held })
                .ok_or(ServiceError::Timeout)
        }
        Sharing::Claimed => (0..CLAIM_TRIES)
            .find_map(|_| {
                // SAFETY: the caller's contract.
                let held = unsafe { Semaphore::try_new() };
                if held.is_none() {
                    delay.delay_us(CLAIM_POLL_US);
                }
                held
            })
            .map(|_held| Claim::Semaphore { _held })
            .ok_or(ServiceError::Timeout),
    }
}

/// One flash region through the SPI100 command engine.
pub struct Flash<D: DelayNs + Copy> {
    controller: Spi100Controller<Host<D>>,
    delay: D,
    sharing: Sharing,
    extent: Extent,
    /// How the part takes addresses; `None`: unknown, read-only.
    addressing: Option<SpiMode>,
}

impl<D: DelayNs + Copy> Flash<D> {
    /// Bind `extent`. Writes are allowed only if it is 4 KiB aligned and the
    /// command engine reads `expected` at flash offset `probe` (bytes the
    /// caller read through the ROM window) in the part's address mode.
    ///
    /// # Safety
    /// The FCH decodes the SPI100 registers at [`SPI_BASE`] and no other
    /// normal-mode code uses the command engine while this exists. If SMM
    /// does, `sharing` says how. The caller runs from RAM.
    pub unsafe fn new(
        delay: D,
        sharing: Sharing,
        extent: Extent,
        probe: u32,
        expected: &[u8],
    ) -> Result<Self, ServiceError> {
        // SAFETY: the caller guarantees SPI100 decode and exclusive BSP use.
        let _lock = unsafe { claim(sharing, delay)? };
        let (controller, mode) = Self::probe(delay, &[extent], probe, expected)?;
        let addressing = mode.filter(|&mode| extent.writable_in(mode));
        fstart_log::info!(
            "spi: region {:#x}+{:#x} {}",
            extent.offset,
            extent.size,
            if addressing.is_some() {
                "writable"
            } else {
                "read-only"
            },
        );
        Ok(Self {
            controller,
            delay,
            sharing,
            extent,
            addressing,
        })
    }

    /// Probe the part once, for both of the PSP's NV regions, `extents`.
    ///
    /// # Safety
    /// The caller must meet [`Self::new`]'s SPI100 ownership and decode requirements.
    pub unsafe fn probe_smm(
        delay: D,
        sharing: Sharing,
        extents: &[Extent],
        probe: u32,
        expected: &[u8],
    ) -> Result<(SpiMode, Option<Rpmc>), ServiceError> {
        // SAFETY: the caller guarantees SPI100 decode and exclusive BSP use.
        let _lock = unsafe { claim(sharing, delay)? };
        let (mut controller, mode) = Self::probe(delay, extents, probe, expected)?;
        let mode = mode.ok_or(ServiceError::NotSupported)?;
        Ok((mode, Self::probe_rpmc(&mut controller)))
    }

    /// The address mode that reads `expected` at `probe` and reaches all of
    /// `extents`.
    fn probe(
        delay: D,
        extents: &[Extent],
        probe: u32,
        expected: &[u8],
    ) -> Result<(Spi100Controller<Host<D>>, Option<SpiMode>), ServiceError> {
        let host = Host {
            delay: Cell::new(delay),
        };
        // SAFETY: the caller of every probe guarantees SPI100 decode.
        let speeds = unsafe { Mmio::new(0) }.at(SPI100_SPEED).extract();
        // The controller's code looks each up in a table of eight.
        if [
            Spi100Speed::NORMAL,
            Spi100Speed::FAST,
            Spi100Speed::ALTERNATE,
            Spi100Speed::TPM,
        ]
        .into_iter()
        .any(|speed| speeds.read(speed) >= 8)
        {
            return Err(ServiceError::HardwareError);
        }
        let mut controller = Spi100Controller::new_with_host(host, u64::from(SPI_BASE), None, 0)
            .map_err(|_| ServiceError::HardwareError)?;
        let mut id = [0u8; 3];
        let identified = controller
            .execute(&mut SpiCommand::read_reg(opcodes::RDID, &mut id))
            .is_ok();
        // Erased bytes read the same at any address: they prove nothing.
        let expected = &expected[..expected.len().min(64)];
        let meaningful = identified && expected.iter().any(|&b| b != 0xff);
        let mut readback = [0u8; 64];
        let readback = &mut readback[..expected.len()];
        let mut reads_as = |addressing| {
            now(spi25::read_with_addressing(
                &mut controller,
                opcodes::READ,
                probe,
                readback,
                addressing,
            ))
            .is_ok()
                && *readback == *expected
        };
        // Both modes may read the probe: 3-byte only if it reaches the rest.
        let probed = Extent {
            offset: probe,
            size: expected.len() as u32,
        };
        let reachable = extents.iter().chain([&probed]).all(|extent| {
            (extent.offset.checked_add(extent.size)).is_some_and(|end| end <= LIMIT_3BYTE)
        });
        let addressing = if !meaningful {
            None
        } else if reachable && reads_as(CommandAddressing::ThreeByte) {
            Some(SpiMode::Addr3Byte)
        } else if reads_as(CommandAddressing::FourByte) {
            Some(SpiMode::Addr4Byte)
        } else {
            None
        };
        fstart_log::info!(
            "spi: JEDEC {:#x}:{:#x}:{:#x}, {}",
            id[0],
            id[1],
            id[2],
            match addressing {
                Some(SpiMode::Addr3Byte) => "3-byte addresses",
                Some(SpiMode::Addr4Byte) => "4-byte addresses",
                None if !meaningful => "read-only (no probe)",
                None => "read-only (reads do not match the ROM window)",
            }
        );
        Ok((controller, addressing))
    }

    /// Whether [`Self::new`] allowed writes.
    pub fn writable(&self) -> bool {
        self.addressing.is_some()
    }

    pub fn extent(&self) -> Extent {
        self.extent
    }

    fn addressing(&self) -> Result<CommandAddressing, ServiceError> {
        match self.addressing {
            Some(SpiMode::Addr3Byte) => Ok(CommandAddressing::ThreeByte),
            Some(SpiMode::Addr4Byte) => Ok(CommandAddressing::FourByte),
            None => Err(ServiceError::NotSupported),
        }
    }

    /// Probe the SPI flash SFDP RPMC parameter table (`0xff03`) in normal mode
    /// before SMM installation.
    fn probe_rpmc(controller: &mut Spi100Controller<Host<D>>) -> Option<Rpmc> {
        const SFDP_MAGIC: [u8; 4] = *b"SFDP";
        const SFDP_RPMC_ID_LSB: u8 = 0x03;
        const SFDP_RPMC_ID_MSB: u8 = 0xff;
        let mut read_sfdp = |addr: u32, buf: &mut [u8]| -> bool {
            let mut cmd = SpiCommand::read_3b(opcodes::RDSFDP, addr, buf).with_dummy_cycles(8);
            controller.execute(&mut cmd).is_ok()
        };
        let mut hdr = [0u8; 8];
        if !read_sfdp(0, &mut hdr) || hdr[..4] != SFDP_MAGIC {
            return None;
        }
        let nph = usize::from(hdr[6]) + 1;
        for i in 0..nph.min(16) {
            let mut ph = [0u8; 8];
            if !read_sfdp(8 + (i as u32) * 8, &mut ph) {
                return None;
            }
            if ph[0] == SFDP_RPMC_ID_LSB && ph[7] == SFDP_RPMC_ID_MSB && ph[2] == 1 && ph[3] == 2 {
                let ptr = u32::from_le_bytes([ph[4], ph[5], ph[6], 0]);
                let mut table = [0u8; 8];
                if !read_sfdp(ptr, &mut table) {
                    return None;
                }
                let config = table[0];
                // Bit 1: counter size (0 = 32-bit). Bit 3, the high half of
                // byte 3 and byte 7 are reserved ones: a table without them is not this one.
                if config & (1 << 1) != 0
                    || config & (1 << 3) == 0
                    || table[3] & 0xf0 != 0xf0
                    || table[7] != 0xff
                {
                    return None;
                }
                return Some(Rpmc {
                    op1: table[1],
                    op2: table[2],
                    counters: ((config >> 4) & 0x0f) + 1,
                    // Bit 2: how the part shows that it is busy.
                    busy: if config & (1 << 2) == 0 {
                        RpmcBusy::ExtendedStatus
                    } else {
                        RpmcBusy::StatusRegister
                    },
                });
            }
        }
        None
    }
}

impl<D: DelayNs + Copy> FlashRegion for Flash<D> {
    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), ServiceError> {
        let address = self.extent.address(offset, bytes.len())?;
        let addressing = self.addressing()?;
        // SAFETY: `self` was constructed with SPI100 decoded at `SPI_BASE`.
        let _lock = unsafe { claim(self.sharing, self.delay)? };
        now(spi25::read_with_addressing(
            &mut self.controller,
            opcodes::READ,
            address,
            bytes,
            addressing,
        ))
    }

    fn program(&mut self, offset: u32, bytes: &[u8]) -> Result<(), ServiceError> {
        let address = self.extent.address(offset, bytes.len())?;
        let addressing = self.addressing()?;
        let mut done = 0;
        while done < bytes.len() {
            // SAFETY: `self` was constructed with SPI100 decoded at
            // `SPI_BASE`. For each command, as SMM may be waiting.
            let _lock = unsafe { claim(self.sharing, self.delay)? };
            let at = address + done as u32;
            let len = (bytes.len() - done)
                .min(PROGRAM_CHUNK)
                .min(PAGE_SIZE - at as usize % PAGE_SIZE);
            now(spi25::program_page_with_addressing(
                &mut self.controller,
                opcodes::PP,
                at,
                &bytes[done..done + len],
                addressing,
            ))?;
            done += len;
        }
        Ok(())
    }

    fn erase(&mut self, offset: u32, length: u32) -> Result<(), ServiceError> {
        let address = self.extent.address(offset, length as usize)?;
        let addressing = self.addressing()?;
        if !address.is_multiple_of(ERASE_SIZE) || !length.is_multiple_of(ERASE_SIZE) {
            return Err(ServiceError::InvalidParam);
        }
        for sector in (address..address + length).step_by(ERASE_SIZE as usize) {
            // SAFETY: `self` was constructed with SPI100 decoded at
            // `SPI_BASE`. For each sector, as SMM may be waiting.
            let _lock = unsafe { claim(self.sharing, self.delay)? };
            now(spi25::erase_block(
                &mut self.controller,
                opcodes::SE_20,
                sector,
                addressing,
                ERASE_POLL_US,
                ERASE_TIMEOUT_US,
            ))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extent_bounds_are_relative_and_closed() {
        let extent = Extent {
            offset: 0xda_0000,
            size: 0x4_0000,
        };
        assert_eq!(extent.address(0, 0x4_0000), Ok(0xda_0000));
        assert_eq!(extent.address(0x3_ffff, 1), Ok(0xdd_ffff));
        assert!(extent.address(0x4_0000, 1).is_err());
        assert!(extent.address(u32::MAX, 2).is_err());
        assert!(extent.address(0, usize::MAX).is_err());
        let upper = Extent {
            offset: LIMIT_3BYTE,
            size: ERASE_SIZE,
        };
        assert!(!upper.writable_in(SpiMode::Addr3Byte));
        assert!(upper.writable_in(SpiMode::Addr4Byte));
    }
}
