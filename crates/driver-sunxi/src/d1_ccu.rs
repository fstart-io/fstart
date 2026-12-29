//! Allwinner D1/T113 (sun20i) Clock Control Unit driver.

use crate::ccu_regs::{D1_CPUX_AXI_CFG, D1_PLL_CPUX, D1_PLL_PERIPH0, SunxiD1CcuRegs};
use crate::pio::{PORT_B, PioGen, Pull, SunxiPio};
use fstart_arch::udelay;
use fstart_core::{mmio, mmio32};
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

pub const D1_CCU_BASE: u64 = 0x0200_1000;
pub const D1_PIO_BASE: u64 = 0x0200_0000;
pub const D1_UART0_BASE: u64 = 0x0250_0000;
pub const D1_MMC0_BASE: u64 = 0x0402_0000;
/// D1 BROM loads the eGON image into SRAM at this base.
pub const D1_SRAM_BASE: u64 = 0x0002_0000;
pub const D1_EGON_MMC_OFFSET: u64 = 8 * 1024;

const OSC24M_FREQ: u32 = 24_000_000;

/// D1 UART0 TX alternate function on PB8.
const UART0_TX_FUNC: u8 = 6;
/// D1 UART0 RX alternate function on PB9.
const UART0_RX_FUNC: u8 = 6;

#[derive(Debug, Clone, Copy)]
pub struct D1CcuConfig {
    /// UART index (0..=5).
    pub uart_index: u8,
}

impl D1CcuConfig {
    #[must_use]
    pub const fn new(uart_index: u8) -> Self {
        Self { uart_index }
    }
}

pub struct D1Ccu {
    ccu: &'static SunxiD1CcuRegs,
    uart_index: u8,
}

impl D1Ccu {
    #[must_use]
    pub fn new_from_config(config: &D1CcuConfig) -> Self {
        Self {
            // SAFETY: the CCU register block is at its fixed hardware address.
            ccu: unsafe { &*(D1_CCU_BASE as usize as *const SunxiD1CcuRegs) },
            uart_index: config.uart_index,
        }
    }

    #[inline(always)]
    fn ccu_read(&self, offset: usize) -> u32 {
        // SAFETY: address is a valid MMIO register within the CCU block.
        unsafe { mmio::read32((D1_CCU_BASE as usize + offset) as *const u32) }
    }

    #[inline(always)]
    fn ccu_write(&self, offset: usize, val: u32) {
        // SAFETY: address is a valid MMIO register within the CCU block.
        unsafe { mmio::write32((D1_CCU_BASE as usize + offset) as *mut u32, val) }
    }

    pub fn init(&self) {
        self.clock_init_pre_dram();
        self.clock_init_uart();
        self.gpio_init_uart();
        udelay(100);
    }

    fn clock_init_pre_dram(&self) {
        // PLL_CPUX: 24 MHz * (42 + 1) = 1032 MHz.
        self.ccu
            .pll_cpux
            .modify(D1_PLL_CPUX::EN::SET + D1_PLL_CPUX::N.val(42));

        // DMA_BGR (CCU + 0x70C): deassert reset (bit 16), enable gate (bit 0).
        let val = self.ccu_read(0x70C);
        self.ccu_write(0x70C, val | (1 << 16));
        let val = self.ccu_read(0x70C);
        self.ccu_write(0x70C, val | (1 << 0));

        for _ in 0..1000 {
            core::hint::spin_loop();
        }

        self.ccu
            .cpux_axi_cfg
            .modify(D1_CPUX_AXI_CFG::CLK_SRC::PllPeriph0_2x + D1_CPUX_AXI_CFG::FACTOR_N.val(1));

        for _ in 0..1000 {
            core::hint::spin_loop();
        }

        self.ccu.pll_periph0.modify(D1_PLL_PERIPH0::LOCK_EN::SET);
        self.ccu.pll_periph0.modify(D1_PLL_PERIPH0::EN::SET);

        // RISCV_CFG_BGR (CCU + 0xD0C): gate + deassert reset.
        self.ccu_write(0xD0C, 0x0001_0001);

        // RISCV_CFG WAKEUP_MASK_REG0..4 (0x0601_0024..0x34).
        const RISCV_CFG_BASE: usize = 0x0601_0000;
        for i in 0..5 {
            // SAFETY: address is a valid MMIO register within the RISCV_CFG
            // block at a fixed hardware address (0x0601_0000 + 0x24..0x34).
            unsafe {
                mmio::write32((RISCV_CFG_BASE + 0x24 + 4 * i) as *mut u32, 0xFFFF_FFFF);
            }
        }
    }

    /// UART BGR (CCU + 0x90C): bits [5:0] gate, bits [21:16] reset.
    fn clock_init_uart(&self) {
        let uart_gate_bit = 1u32 << self.uart_index;
        let uart_rst_bit = 1u32 << (16 + self.uart_index);

        let val = self.ccu.uart_bgr.get();
        self.ccu.uart_bgr.set(val & !uart_rst_bit);

        let val = self.ccu.uart_bgr.get();
        self.ccu.uart_bgr.set(val & !uart_gate_bit);

        let val = self.ccu.uart_bgr.get();
        self.ccu.uart_bgr.set(val | uart_rst_bit);

        let val = self.ccu.uart_bgr.get();
        self.ccu.uart_bgr.set(val | uart_gate_bit);
    }

    fn gpio_init_uart(&self) {
        if self.uart_index != 0 {
            return;
        }

        let pio = SunxiPio::new(mmio32(D1_PIO_BASE), PioGen::Ncat2);
        pio.set_function(PORT_B, 8, UART0_TX_FUNC);
        pio.set_function(PORT_B, 9, UART0_RX_FUNC);
        pio.set_pull(PORT_B, 9, Pull::Up);
    }

    #[must_use]
    pub const fn osc24m_freq(&self) -> u32 {
        OSC24M_FREQ
    }

    /// PLL_PERIPH0 frequency in Hz (MMC clock source).
    #[must_use]
    pub fn pll_periph0_freq(&self) -> u32 {
        self.ccu.pll_periph0_freq()
    }
}
