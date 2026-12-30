//! A20 clock, timer, and UART0 pin setup.

use fstart_arch::{sdelay, set_cntfrq};
use fstart_core::mmio::{self, MmioBus};
use fstart_core::services::ServiceError;
use fstart_core::{Mmio32, MmioAddr, mmio32};
use tock_registers::{Read, Write};

use crate::ccu_regs::{
    PLL6_CFG,
    sunxi_a20_ccu_regs::{self, Interface as _},
};

pub const A20_CCU_BASE: u64 = 0x01c2_0000;
pub const A20_PIO_BASE: u64 = 0x01c2_0800;
pub const A20_DRAMC_BASE: u64 = 0x01c0_1000;
pub const A20_UART0_BASE: u64 = 0x01c2_8000;
pub const A20_MMC0_BASE: u64 = 0x01c0_f000;
pub const A20_SPI0_BASE: u64 = 0x01c0_5000;

const OSC24M_FREQ: u32 = 24_000_000;
const PLL1_CFG_DEFAULT: u32 = 0xa100_5000;
const PLL6_CFG_DEFAULT: u32 = 0xa100_9911;
const CPU_CLK_SRC_PLL1: u32 = 0x02 << 16;
const CPU_CLK_SRC_OSC24M: u32 = 0x01 << 16;
const AXI_AHB_APB0_DEFAULT: u32 = 1 << 4;
const AHB_GATE_DMA: u32 = 1 << 6;
const AHB_GATE_SATA: u32 = 1 << 25;
const APB1_GATE_UART0: u32 = 1 << 16;

/// A20 UART whose APB1 clock gate the board uses for its console.
#[derive(Debug, Clone, Copy)]
#[repr(u8)]
pub enum A20Uart {
    Uart0 = 0,
    Uart1 = 1,
    Uart2 = 2,
    Uart3 = 3,
    Uart4 = 4,
    Uart5 = 5,
    Uart6 = 6,
    Uart7 = 7,
}
const TIMER0_CTRL_OFF: usize = 0xc10;
const TIMER0_INTV_OFF: usize = 0xc14;
const TIMER0_EN: u32 = 1;
const TIMER0_RELOAD: u32 = 1 << 1;
const TIMER0_CLK_SRC_OSC24M: u32 = 1 << 2;

#[derive(Debug, Clone, Copy)]
pub struct A20CcuConfig {
    pub console: A20Uart,
}

impl A20CcuConfig {
    #[must_use]
    pub const fn new(console: A20Uart) -> Self {
        Self { console }
    }

    #[must_use]
    pub const fn build(self) -> Self {
        self
    }
}

impl Default for A20CcuConfig {
    fn default() -> Self {
        Self::new(A20Uart::Uart0)
    }
}

pub struct A20Ccu {
    ccu: sunxi_a20_ccu_regs::Real,
    _config: &'static A20CcuConfig,
}

// SAFETY: early firmware accesses fixed MMIO from one execution context.
unsafe impl Send for A20Ccu {}
// SAFETY: early firmware accesses fixed MMIO from one execution context.
unsafe impl Sync for A20Ccu {}

impl A20Ccu {
    #[must_use]
    pub fn new_from_config(config: &'static A20CcuConfig) -> Self {
        Self {
            // SAFETY: A20 CCU has a fixed physical MMIO mapping.
            ccu: unsafe {
                sunxi_a20_ccu_regs::Real::new(MmioBus::from_addr(A20_CCU_BASE as usize))
            },
            _config: config,
        }
    }

    #[must_use]
    pub const fn uart0_addr() -> MmioAddr<Mmio32> {
        mmio32(A20_UART0_BASE)
    }

    #[inline(always)]
    fn timer_write(&self, offset: usize, value: u32) {
        // SAFETY: Timer0 belongs to the A20 CCU MMIO region.
        unsafe { mmio::write32((A20_CCU_BASE as usize + offset) as *mut u32, value) }
    }

    #[inline(always)]
    fn set_bits(&self, register: impl Read<DataType = u32> + Write + Copy, bits: u32) {
        register.set(register.get() | bits);
    }

    fn timer_init(&self) {
        self.timer_write(TIMER0_INTV_OFF, u32::MAX);
        self.timer_write(
            TIMER0_CTRL_OFF,
            TIMER0_EN | TIMER0_RELOAD | TIMER0_CLK_SRC_OSC24M,
        );
    }

    fn clock_init_safe(&self) {
        self.ccu
            .cpu_ahb_apb0_cfg()
            .set(AXI_AHB_APB0_DEFAULT | CPU_CLK_SRC_OSC24M);
        sdelay(20);
        self.ccu.pll1_cfg().set(PLL1_CFG_DEFAULT);
        sdelay(200);
        self.ccu
            .cpu_ahb_apb0_cfg()
            .set(AXI_AHB_APB0_DEFAULT | CPU_CLK_SRC_PLL1);
        sdelay(20);

        self.set_bits(self.ccu.ahb_gate0(), AHB_GATE_DMA);
        self.ccu.pll6_cfg().set(PLL6_CFG_DEFAULT);
        self.set_bits(self.ccu.ahb_gate0(), AHB_GATE_SATA);
        self.ccu.pll6_cfg().modify(PLL6_CFG::SATA_EN::SET);
    }

    fn clock_init_uart(&self) {
        self.ccu.apb1_clk_div().set(0);
        self.set_bits(
            self.ccu.apb1_gate(),
            APB1_GATE_UART0 << self._config.console as u8,
        );
    }

    /// UART0 pins: PB22 (TX), PB23 (RX, pull-up).
    fn gpio_init_uart(&self) {
        if !matches!(self._config.console, A20Uart::Uart0) {
            return;
        }
        let pio = crate::pio::SunxiPio::new(mmio32(A20_PIO_BASE), crate::pio::PioGen::Legacy);
        pio.set_function(crate::pio::PORT_B, 22, 2);
        pio.set_function(crate::pio::PORT_B, 23, 2);
        pio.set_pull(crate::pio::PORT_B, 23, crate::pio::Pull::Up);
    }

    pub fn init_early(&self) -> Result<(), ServiceError> {
        self.timer_init();
        self.clock_init_safe();
        set_cntfrq(OSC24M_FREQ);
        self.clock_init_uart();
        self.gpio_init_uart();
        sdelay(10_000);
        Ok(())
    }
}
