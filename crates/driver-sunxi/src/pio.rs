//! Allwinner sunxi PIO (GPIO) pin controller (legacy A20/H3/H5 and NCAT2 D1/T113).

use fstart_core::{Mmio32, MmioAddr, mmio};

/// PIO pin controller generation — determines bank stride and pull offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PioGen {
    /// A10/A20/H3/H5 legacy banks: 0x24-byte stride and PULL at 0x1c.
    Legacy,
    /// D1, T113, R528 (NCAT2): 0x30-byte stride and PULL at 0x24.
    Ncat2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Pull {
    Disabled = 0,
    Up = 1,
    Down = 2,
}

pub const PORT_A: u8 = 0;
pub const PORT_B: u8 = 1;
pub const PORT_C: u8 = 2;
pub const PORT_F: u8 = 5;

const BANK_STRIDE_LEGACY: usize = 0x24;
const BANK_STRIDE_NCAT2: usize = 0x30;
const CFG0_OFF: usize = 0;
const DRV0_OFF: usize = 0x14;
const PULL0_OFF_LEGACY: usize = 0x1c;
const PULL0_OFF_NCAT2: usize = 0x24;

pub struct SunxiPio {
    base: usize,
    bank_stride: usize,
    pull0_off: usize,
}

impl SunxiPio {
    #[must_use]
    pub const fn new(base: MmioAddr<Mmio32>, generation: PioGen) -> Self {
        let (bank_stride, pull0_off) = match generation {
            PioGen::Legacy => (BANK_STRIDE_LEGACY, PULL0_OFF_LEGACY),
            PioGen::Ncat2 => (BANK_STRIDE_NCAT2, PULL0_OFF_NCAT2),
        };
        Self {
            base: base.raw() as usize,
            bank_stride,
            pull0_off,
        }
    }

    #[inline(always)]
    fn bank_base(&self, port: u8) -> usize {
        self.base + port as usize * self.bank_stride
    }

    pub fn set_function(&self, port: u8, pin: u8, function: u8) {
        let addr = (self.bank_base(port) + CFG0_OFF + (pin as usize >> 3) * 4) as *mut u32;
        let shift = (pin as u32 & 7) * 4;
        // SAFETY: sunxi PIO register calculated from its fixed MMIO mapping.
        unsafe {
            let value = mmio::read32(addr.cast_const());
            mmio::write32(
                addr,
                (value & !(0xf << shift)) | ((function as u32 & 0xf) << shift),
            );
        }
    }

    pub fn set_pull(&self, port: u8, pin: u8, pull: Pull) {
        let addr = (self.bank_base(port) + self.pull0_off + (pin as usize >> 4) * 4) as *mut u32;
        let shift = (pin as u32 & 15) * 2;
        // SAFETY: sunxi PIO register calculated from its fixed MMIO mapping.
        unsafe {
            let value = mmio::read32(addr.cast_const());
            mmio::write32(addr, (value & !(3 << shift)) | (pull as u32) << shift);
        }
    }

    pub fn write_cfg_raw(&self, port: u8, index: usize, value: u32) {
        // SAFETY: sunxi PIO register calculated from its fixed MMIO mapping.
        unsafe {
            mmio::write32(
                (self.bank_base(port) + CFG0_OFF + index * 4) as *mut u32,
                value,
            )
        }
    }

    pub fn write_drv_raw(&self, port: u8, index: usize, value: u32) {
        // SAFETY: sunxi PIO register calculated from its fixed MMIO mapping.
        unsafe {
            mmio::write32(
                (self.bank_base(port) + DRV0_OFF + index * 4) as *mut u32,
                value,
            )
        }
    }

    pub fn write_pull_raw(&self, port: u8, index: usize, value: u32) {
        // SAFETY: sunxi PIO register calculated from its fixed MMIO mapping.
        unsafe {
            mmio::write32(
                (self.bank_base(port) + self.pull0_off + index * 4) as *mut u32,
                value,
            )
        }
    }
}
