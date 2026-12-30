//! Allwinner H3/H2+ (sun8i) Clock Control Unit driver (U-Boot `clock_sun6i.c`).

#![expect(
    clippy::identity_op,
    reason = "Bit-field shifts like (x << 0) document register layout"
)]

use crate::ccu_regs::{
    H3_CCU_SEC_SWITCH,
    sunxi_h3_ccu_regs::{self, Interface as _},
};
use fstart_arch::{sdelay, set_cntfrq};
use fstart_core::mmio::MmioBus;
use fstart_core::services::ServiceError;
use fstart_core::{Mmio32, MmioAddr, mmio, mmio32};
use tock_registers::{Read, Write};

/// OSC24M frequency (Hz); also the ARM Generic Timer (CNTFRQ) source.
const OSC24M_FREQ: u32 = 24_000_000;

/// PLL_CPUX default: 408 MHz = 24 * 17 * 1 / (1 * 1)
/// N=17, K=1, M=1, P=1 → 24 * 17 = 408 MHz.
/// Raw: N-1=16 << 8, K-1=0 << 4, M-1=0, P=0 << 16, EN=1 << 31
const PLL_CPUX_408MHZ: u32 = (1 << 31) | (16 << 8);

/// PLL6 default: 600 MHz (from U-Boot).
/// Raw value: 0x90041811 → N=24(+1=25), K=1(+1=2), EN=1
/// 24 * 25 * 2 / 2 = 600 MHz
const PLL6_DEFAULT: u32 = 0x9004_1811;

/// CPU clock source: OSC24M (safe for PLL reconfiguration; 0 = 32 kHz LOSC).
const CPU_CLK_SRC_OSC24M: u32 = 0x01 << 16;
const CPU_CLK_SRC_PLL_CPUX: u32 = 0x02 << 16;
/// AXI = CPUX/3 (raw 2), APB/ATB = CPUX/2 (raw 1 << 8). Matches U-Boot.
const CPU_AXI_APB_DIV: u32 = (0x01 << 8) | 0x02;

/// AHB1/APB1 dividers: AHB1 = PLL6/3 = 200 MHz, APB1 = AHB1/2 = 100 MHz.
///
/// Matches U-Boot `AHB1_ABP1_DIV_DEFAULT` (0x3180):
///   bits [13:12] = 11  → AHB1_CLK_SRC = PLL6
///   bits  [9:8]  = 01  → APB1_CLK_RATIO = 2 (÷2  → 100 MHz)
///   bits  [7:6]  = 10  → AHB1_PRE_DIV = 3  (÷3  → 200 MHz)
///   bits  [5:4]  = 00  → AHB1_CLK_RATIO = 1 (÷1, no extra div)
const AHB1_APB1_DEFAULT: u32 = (0x03 << 12) | (0x01 << 8) | (0x02 << 6);

const APB2_CLK_SRC_OSC24M: u32 = 0x01 << 24;

/// MBUS clock: gate=enable, source=PLL6, N=1, M=4 → 600/4 = 150 MHz.
///
/// Matches U-Boot `MBUS_CLK_DEFAULT` (0x81000003) for sun8i/H3.
const MBUS_CLK_DEFAULT: u32 = (1 << 31) | (0x01 << 24) | (3 << 0);

/// PLL6 (PERIPH0) lock status bit — bit 28 of `pll6_cfg`.
///
/// The BROM / U-Boot poll this bit after enabling PLL6 before switching
/// AHB1 clock source to PLL6.  Without waiting for lock the AHB1 bus
/// clock is derived from an unlocked / inactive PLL, which halts all
/// APB1-connected peripherals (including the CCU itself) on cold boot.
const PLL6_LOCK_BIT: u32 = 1 << 28;

/// Timer 0 control register offset (from CCU base, Timer block at +0xC00).
const TIMER0_CTRL_OFF: usize = 0xC10;
/// Timer 0 interval value register offset.
const TIMER0_INTV_OFF: usize = 0xC14;

const TIMER0_EN: u32 = 1 << 0;
const TIMER0_RELOAD: u32 = 1 << 1;
const TIMER0_CLK_SRC_OSC24M: u32 = 1 << 2;

// Bus gate bits (offset 0x60 — bus_gate0)
const BUS_GATE0_DMA: u32 = 1 << 6;

// APB2 bus gate bits (offset 0x6C — bus_gate3): UART0-3 at bits 16-19
const BUS_GATE3_UART0: u32 = 1 << 16;

// APB2 reset bits (offset 0x2D8): UART0-3 at bits 16-19
const APB2_RST_UART0: u32 = 1 << 16;

const PRCM_BASE: usize = 0x01F0_1400;
const PRCM_SEC_SWITCH_OFF: usize = 0x1D0;
const PRCM_SEC_SWITCH_APB0_CLK_NONSEC: u32 = 1 << 0;
const PRCM_SEC_SWITCH_PLL_CFG_NONSEC: u32 = 1 << 1;
const PRCM_SEC_SWITCH_PWR_GATE_NONSEC: u32 = 1 << 2;

/// H3 UART0 TX alternate function on PA4.
const UART0_TX_FUNC: u8 = 2;
/// H3 UART0 RX alternate function on PA5.
const UART0_RX_FUNC: u8 = 2;

#[derive(Debug, Clone, Copy)]
pub struct H3CcuConfig {
    pub uart_index: u8,
}
impl H3CcuConfig {
    #[must_use]
    pub const fn new(uart_index: u8) -> Self {
        Self { uart_index }
    }
}
pub const H3_CCU_BASE: u64 = 0x01c2_0000;
pub const H3_PIO_BASE: u64 = 0x01c2_0800;
pub const H3_UART0_BASE: u64 = 0x01c2_8000;
pub const H3_SPI0_BASE: u64 = 0x01c6_8000;

pub struct H3Ccu {
    ccu: sunxi_h3_ccu_regs::Real,

    uart_index: u8,
}

// SAFETY: MMIO registers are at fixed hardware addresses from the board metadata.
unsafe impl Send for H3Ccu {}
unsafe impl Sync for H3Ccu {}

impl H3Ccu {
    #[inline(always)]
    fn timer_write(&self, offset: usize, val: u32) {
        unsafe { mmio::write32((H3_CCU_BASE as usize + offset) as *mut u32, val) }
    }

    #[inline(always)]
    fn set_bits_raw(&self, reg: impl Read<DataType = u32> + Write + Copy, bits: u32) {
        let val = reg.get();
        reg.set(val | bits);
    }

    fn timer_init(&self) {
        self.timer_write(TIMER0_INTV_OFF, 0xFFFF_FFFF);
        self.timer_write(
            TIMER0_CTRL_OFF,
            TIMER0_EN | TIMER0_RELOAD | TIMER0_CLK_SRC_OSC24M,
        );
    }

    /// **Ordering is critical for SD-card boot:** the BROM leaves PLL6 running
    /// after FEL boot but NOT after SD-card boot. AHB1 must only be switched to
    /// PLL6 after PLL6 locks, or the AHB1/APB1 bus clock drops to 0 Hz and
    /// freezes all APB1 peripherals (including CCU register access).
    fn clock_init_safe(&self) {
        // Switch CPU to OSC24M before reprogramming PLL_CPUX.
        self.ccu
            .cpu_axi_cfg()
            .set(CPU_CLK_SRC_OSC24M | CPU_AXI_APB_DIV);
        sdelay(20);

        self.ccu.pll_cpux().set(PLL_CPUX_408MHZ);
        while (self.ccu.pll_cpux().get() & PLL6_LOCK_BIT) == 0 {
            core::hint::spin_loop();
        }
        sdelay(200);

        // Switch CPU back to PLL_CPUX before touching PLL6/AHB1.
        self.ccu
            .cpu_axi_cfg()
            .set(CPU_CLK_SRC_PLL_CPUX | CPU_AXI_APB_DIV);
        sdelay(20);

        self.ccu.pll6_cfg().set(PLL6_DEFAULT);
        while (self.ccu.pll6_cfg().get() & PLL6_LOCK_BIT) == 0 {
            core::hint::spin_loop();
        }

        self.ccu.ahb1_apb1_div().set(AHB1_APB1_DEFAULT);

        self.ccu.mbus_clk_cfg().set(MBUS_CLK_DEFAULT);
        self.ccu.mbus_reset().set(1 << 31);
        sdelay(20);

        self.set_bits_raw(self.ccu.bus_gate0(), BUS_GATE0_DMA);
    }

    /// H3 boots in secure mode; open CCU and PRCM switches for non-secure peripheral access.
    fn clock_init_sec(&self) {
        self.ccu.ccu_sec_switch().write(
            H3_CCU_SEC_SWITCH::MBUS_NONSEC::SET
                + H3_CCU_SEC_SWITCH::BUS_NONSEC::SET
                + H3_CCU_SEC_SWITCH::PLL_NONSEC::SET,
        );

        // SAFETY: PRCM base address is fixed hardware.
        unsafe {
            let prcm_sec = (PRCM_BASE + PRCM_SEC_SWITCH_OFF) as *mut u32;
            let val = fstart_core::mmio::read32(prcm_sec);
            fstart_core::mmio::write32(
                prcm_sec,
                val | PRCM_SEC_SWITCH_APB0_CLK_NONSEC
                    | PRCM_SEC_SWITCH_PLL_CFG_NONSEC
                    | PRCM_SEC_SWITCH_PWR_GATE_NONSEC,
            );
        }
    }

    fn clock_init_uart(&self) {
        self.ccu.apb2_div().set(APB2_CLK_SRC_OSC24M);

        let uart_bit = BUS_GATE3_UART0 << self.uart_index;
        let reset_bit = APB2_RST_UART0 << self.uart_index;

        self.set_bits_raw(self.ccu.bus_gate3(), uart_bit);
        self.set_bits_raw(self.ccu.apb2_reset(), reset_bit);
    }

    fn gpio_init_uart(&self) {
        if self.uart_index != 0 {
            return;
        }

        let pio = crate::pio::SunxiPio::new(mmio32(H3_PIO_BASE), crate::pio::PioGen::Legacy);
        pio.set_function(crate::pio::PORT_A, 4, UART0_TX_FUNC);
        pio.set_function(crate::pio::PORT_A, 5, UART0_RX_FUNC);
        pio.set_pull(crate::pio::PORT_A, 5, crate::pio::Pull::Up);
    }
}

impl H3Ccu {
    #[must_use]
    pub fn new_from_config(config: &'static H3CcuConfig) -> Self {
        Self {
            // SAFETY: H3 CCU has a fixed physical MMIO mapping.
            ccu: unsafe { sunxi_h3_ccu_regs::Real::new(MmioBus::from_addr(H3_CCU_BASE as usize)) },
            uart_index: config.uart_index,
        }
    }
    #[must_use]
    pub const fn uart0_addr() -> MmioAddr<Mmio32> {
        mmio32(H3_UART0_BASE)
    }
    pub fn init_early(&self) -> Result<(), ServiceError> {
        self.timer_init();
        self.clock_init_safe();
        self.clock_init_sec();
        set_cntfrq(OSC24M_FREQ);
        self.clock_init_uart();
        self.gpio_init_uart();
        sdelay(10_000);
        Ok(())
    }
}
