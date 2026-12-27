//! The flash of a Bay Trail SoC for code that runs from it, before DRAM init:
//! reads and page programs by hardware sequencing. RO appends to the slots'
//! journal with it and never erases.

use super::{FlashExtent, silvermont_sbase_addr};
use crate::{
    baytrail::{self, lpc},
    southbridge::spibar::{FREG, HSFC, HSFS, SpiRegs},
};
use fstart_core::services::{FlashRegion, ServiceError};
use tock_registers::interfaces::{Readable, Writeable};

const FIFO: usize = 64;
const PAGE: u32 = 256;

pub struct CarSpi {
    regs: &'static SpiRegs,
    extent: FlashExtent,
}

impl CarSpi {
    /// # Safety
    /// The boot CPU alone, with SBASE and ECAM mapped uncached, and the stack
    /// and the live page tables in cache-as-RAM. Nothing that runs is in
    /// `extent`.
    pub unsafe fn new(extent: FlashExtent) -> Result<Self, ServiceError> {
        if silvermont_sbase_addr(lpc::device().read32(lpc::SBASE))
            != Some(baytrail::SPI_BASE.into())
        {
            return Err(ServiceError::HardwareError);
        }
        extent.address(0, extent.size as usize)?;
        // SAFETY: SBASE decodes the controller here; the caller mapped it.
        let regs = unsafe { &*(baytrail::SPI_BASE as *const SpiRegs) };
        let bios = &regs.freg[1];
        if !regs.hsfs.is_set(HSFS::FDV)
            || (bios.read(FREG::BASE) << 12) > extent.offset
            || ((bios.read(FREG::LIMIT) + 1) << 12) != extent.chip_size
        {
            return Err(ServiceError::HardwareError);
        }
        Ok(Self { regs, extent })
    }

    /// One cycle of at most [`FIFO`] bytes at `address` of the part.
    fn cycle(&self, address: u32, size: usize, write: bool) -> Result<(), ServiceError> {
        if !(1..=FIFO).contains(&size) || self.regs.hsfs.is_set(HSFS::SCIP) {
            return Err(ServiceError::HardwareError);
        }
        let cycle = if write {
            HSFC::CYCLE::Write
        } else {
            HSFC::CYCLE::Read
        };
        let command = HSFC::GO::SET + cycle + HSFC::COUNT.val(size as u16 - 1);
        self.regs
            .hsfs
            .write(HSFS::FDONE::SET + HSFS::FCERR::SET + HSFS::AEL::SET);
        self.regs.faddr.set(address);
        // The flash serves no fetch while it is programmed, and Silvermont
        // cannot run code from its cache-as-RAM. So the start of the cycle and
        // the wait for its end are in one cache line, which is fetched before.
        let status: u16;
        // SAFETY: HSFS and HSFC of the checked SBASE. If the controller stays
        // busy, there is no code to return to.
        unsafe {
            core::arch::asm!(
                ".p2align 6",
                "mov ecx, 0x1000000",
                "mov [rdi + 6], si",
                "2: movzx eax, word ptr [rdi + 4]",
                "test al, 0x20",
                "jnz 3f",
                "test al, 7",
                "jnz 5f",
                "3: pause",
                "dec ecx",
                "jnz 2b",
                "test al, 0x20",
                "jz 5f",
                "cli",
                "4: hlt",
                "jmp 4b",
                "5:",
                in("rdi") baytrail::SPI_BASE as usize,
                in("si") command.value,
                out("eax") status,
                out("ecx") _,
                options(nostack),
            );
        }
        if status & 7 != HSFS::FDONE::SET.value {
            return Err(ServiceError::HardwareError);
        }
        Ok(())
    }
}

impl FlashRegion for CarSpi {
    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), ServiceError> {
        let mut address = self.extent.address(offset, bytes.len())?;
        for block in bytes.chunks_mut(FIFO) {
            self.cycle(address, block.len(), false)?;
            for (word, reg) in block.chunks_mut(4).zip(&self.regs.fdata) {
                word.copy_from_slice(&reg.get().to_le_bytes()[..word.len()]);
            }
            address += block.len() as u32;
        }
        Ok(())
    }

    fn program(&mut self, offset: u32, bytes: &[u8]) -> Result<(), ServiceError> {
        let mut address = self.extent.address(offset, bytes.len())?;
        let bcr = &lpc::spi().bcr;
        if !bcr.is_set(lpc::BCR::WPD) || bcr.is_set(lpc::BCR::EISS) {
            return Err(ServiceError::NotSupported);
        }
        for block in bytes.chunks(FIFO) {
            if address % PAGE + block.len() as u32 > PAGE {
                return Err(ServiceError::InvalidParam);
            }
            for (bytes, reg) in block.chunks(4).zip(&self.regs.fdata) {
                let mut word = [0xff; 4];
                word[..bytes.len()].copy_from_slice(bytes);
                reg.set(u32::from_le_bytes(word));
            }
            self.cycle(address, block.len(), true)?;
            address += block.len() as u32;
        }
        Ok(())
    }

    fn erase(&mut self, _: u32, _: u32) -> Result<(), ServiceError> {
        Err(ServiceError::NotSupported)
    }
}
