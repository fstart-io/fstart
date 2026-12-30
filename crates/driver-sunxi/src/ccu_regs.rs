//! A20 Clock Control Unit register definitions.

use fstart_core::mmio::MmioBus;
use tock_registers::{Read, Write, register_bitfields, register_map};

register_bitfields! [u32,
    pub PLL5_CFG [
        M OFFSET(0) NUMBITS(2) [],
        M1 OFFSET(2) NUMBITS(2) [],
        K OFFSET(4) NUMBITS(2) [],
        LDO OFFSET(7) NUMBITS(1) [],
        N OFFSET(8) NUMBITS(5) [],
        P OFFSET(16) NUMBITS(2) [],
        BW OFFSET(18) NUMBITS(1) [],
        VCO_GAIN OFFSET(19) NUMBITS(1) [],
        BIAS OFFSET(20) NUMBITS(5) [],
        VCO_BIAS OFFSET(25) NUMBITS(1) [],
        DDR_CLK OFFSET(29) NUMBITS(1) [],
        BYPASS OFFSET(30) NUMBITS(1) [],
        EN OFFSET(31) NUMBITS(1) []
    ],
    pub PLL6_CFG [
        K OFFSET(4) NUMBITS(2) [],
        N OFFSET(8) NUMBITS(5) [],
        SATA_EN OFFSET(14) NUMBITS(1) [],
        EN OFFSET(31) NUMBITS(1) []
    ],
    pub MBUS_CLK [
        M OFFSET(0) NUMBITS(4) [],
        N OFFSET(16) NUMBITS(2) [],
        CLK_SRC OFFSET(24) NUMBITS(2) [],
        GATE OFFSET(31) NUMBITS(1) []
    ],
    pub MMC_CLK [
        M OFFSET(0) NUMBITS(4) [],
        OCLK_DLY OFFSET(8) NUMBITS(3) [],
        N OFFSET(16) NUMBITS(2) [],
        SCLK_DLY OFFSET(20) NUMBITS(3) [],
        CLK_SRC OFFSET(24) NUMBITS(2) [
            Osc24M = 0,
            Pll6 = 1
        ],
        ENABLE OFFSET(31) NUMBITS(1) []
    ]
];

register_map! {
    #![bus(MmioBus)]
    /// A20 CCU subset used by early boot.
    pub sunxi_a20_ccu_regs {
        0x00 => pll1_cfg: u32 { Read, Write },
        0x04 => _,
        0x20 => pll5_cfg: PLL5_CFG::Register { Read, Write },
        0x24 => _,
        0x28 => pll6_cfg: PLL6_CFG::Register { Read, Write },
        0x2c => _,
        0x54 => cpu_ahb_apb0_cfg: u32 { Read, Write },
        0x58 => apb1_clk_div: u32 { Read, Write },
        0x5c => _,
        0x60 => ahb_gate0: u32 { Read, Write },
        0x64 => _,
        0x6c => apb1_gate: u32 { Read, Write },
        0x70 => _,
        0x88 => mmc_clk0: MMC_CLK::Register { Read, Write },
        0x8c => mmc_clk1: MMC_CLK::Register { Read, Write },
        0x90 => mmc_clk2: MMC_CLK::Register { Read, Write },
        0x94 => mmc_clk3: MMC_CLK::Register { Read, Write },
        0x98 => _,
        0xd0 => gps_clk_cfg: u32 { Read, Write },
        0xd4 => _,
        0x15c => mbus_clk_cfg: MBUS_CLK::Register { Read, Write },
    }
}

/// Return A20 PLL5P frequency in Hz.
pub fn a20_pll5p_freq(ccu: sunxi_a20_ccu_regs::Real) -> u32 {
    use sunxi_a20_ccu_regs::Interface as _;
    let n = ccu.pll5_cfg().read(PLL5_CFG::N);
    let k = ccu.pll5_cfg().read(PLL5_CFG::K) + 1;
    let p = ccu.pll5_cfg().read(PLL5_CFG::P);
    (24_000_000 * n * k) >> p
}

/// Return A20 PLL6 frequency in Hz.
pub fn a20_pll6_freq(ccu: sunxi_a20_ccu_regs::Real) -> u32 {
    use sunxi_a20_ccu_regs::Interface as _;
    let n = ccu.pll6_cfg().read(PLL6_CFG::N) + 1;
    let k = ccu.pll6_cfg().read(PLL6_CFG::K) + 1;
    24_000_000 * n * k / 2
}

register_bitfields! [u32,
    /// H3 PLL_CPUX configuration (PLL1).
    ///
    /// freq = 24MHz * N * K / (M * P)
    pub H3_PLL_CPUX [
        /// Pre-divider M (actual = raw + 1).
        M OFFSET(0) NUMBITS(2) [],
        /// Multiplier K (actual = raw + 1).
        K OFFSET(4) NUMBITS(2) [],
        /// Multiplier N (actual = raw + 1).
        N OFFSET(8) NUMBITS(5) [],
        /// Post-divider P (actual = 2^raw).
        P OFFSET(16) NUMBITS(2) [],
        /// PLL enable.
        EN OFFSET(31) NUMBITS(1) []
    ],
    /// H3 PLL_DDR (PLL5) configuration — DRAM PLL.
    ///
    /// freq = 24MHz * N * K / M
    pub H3_PLL5_CFG [
        /// Pre-divider M (actual = raw + 1).
        M OFFSET(0) NUMBITS(2) [],
        /// Multiplier K (actual = raw + 1).
        K OFFSET(4) NUMBITS(2) [],
        /// Multiplier N (actual = raw + 1).
        N OFFSET(8) NUMBITS(5) [],
        /// PLL update trigger (self-clearing).
        UPD OFFSET(20) NUMBITS(1) [],
        /// Sigma-delta modulation enable.
        SIGMA_DELTA_EN OFFSET(24) NUMBITS(1) [],
        /// PLL enable.
        EN OFFSET(31) NUMBITS(1) []
    ],
    /// H3 PLL_PERIPH0 (PLL6) configuration — peripheral PLL.
    ///
    /// freq = 24MHz * N * K / 2
    pub H3_PLL6_CFG [
        /// Multiplier K (actual = raw + 1).
        K OFFSET(4) NUMBITS(2) [],
        /// Multiplier N (actual = raw + 1).
        N OFFSET(8) NUMBITS(5) [],
        /// PLL lock status (read-only). Polls to 1 when PLL is stable.
        LOCK OFFSET(28) NUMBITS(1) [],
        /// PLL enable.
        EN OFFSET(31) NUMBITS(1) []
    ],
    /// H3 DRAM clock configuration register (0xF4).
    pub H3_DRAM_CLK [
        /// Clock divider M (actual = raw + 1).
        M OFFSET(0) NUMBITS(4) [],
        /// Clock update trigger (self-clearing).
        UPD OFFSET(16) NUMBITS(1) [],
        /// Clock source: 0=PLL_DDR (PLL5), 1=PLL_DDR1.
        CLK_SRC OFFSET(20) NUMBITS(2) [],
        /// DRAM controller reset (active-high).
        RST OFFSET(31) NUMBITS(1) []
    ],
    /// H3 CCU security switch register (0x2F0).
    ///
    /// On H3, the BROM boots in secure mode. These bits must be set
    /// to allow non-secure access to clocks and bus controllers.
    pub H3_CCU_SEC_SWITCH [
        /// Allow non-secure access to PLL configuration.
        PLL_NONSEC OFFSET(0) NUMBITS(1) [],
        /// Allow non-secure access to bus clocks.
        BUS_NONSEC OFFSET(1) NUMBITS(1) [],
        /// Allow non-secure access to MBUS.
        MBUS_NONSEC OFFSET(2) NUMBITS(1) []
    ]
];

register_map! {
    #![bus(MmioBus)]
    /// Allwinner H3/H2+ CCU register block (base `0x01C2_0000`).
    pub sunxi_h3_ccu_regs {
        /// PLL_CPUX (CPU PLL) configuration.
        0x000 => pll_cpux: H3_PLL_CPUX::Register { Read, Write },
        0x004 => _,
        /// PLL_VIDEO (PLL3) configuration (0x010).
        0x010 => pll3_cfg: u32 { Read, Write },
        0x014 => _,
        /// PLL_DDR (DRAM PLL, also called PLL5) configuration.
        0x020 => pll5_cfg: H3_PLL5_CFG::Register { Read, Write },
        0x024 => _,
        /// PLL_PERIPH0 (peripheral PLL, also called PLL6) configuration.
        0x028 => pll6_cfg: H3_PLL6_CFG::Register { Read, Write },
        0x02C => _,
        /// PLL_DE (PLL10) configuration (0x048).
        0x048 => pll10_cfg: u32 { Read, Write },
        0x04C => _,
        /// CPU / AXI clock divider configuration.
        0x050 => cpu_axi_cfg: u32 { Read, Write },
        /// AHB1 / APB1 clock divider configuration.
        0x054 => ahb1_apb1_div: u32 { Read, Write },
        /// APB2 clock divider (UART clock source on H3).
        0x058 => apb2_div: u32 { Read, Write },
        0x05C => _,
        /// Bus clock gating register 0 (AHB1 gates: DMA, MMC, DRAM, etc.).
        0x060 => bus_gate0: u32 { Read, Write },
        /// Bus clock gating register 1.
        0x064 => bus_gate1: u32 { Read, Write },
        /// Bus clock gating register 2 (APB1 gates).
        0x068 => bus_gate2: u32 { Read, Write },
        /// Bus clock gating register 3 (APB2 gates: UART, I2C, etc.).
        0x06C => bus_gate3: u32 { Read, Write },
        0x070 => _,
        /// MMC module clock 0.
        0x088 => mmc_clk0: MMC_CLK::Register { Read, Write },
        /// MMC module clock 1.
        0x08C => mmc_clk1: MMC_CLK::Register { Read, Write },
        /// MMC module clock 2.
        0x090 => mmc_clk2: MMC_CLK::Register { Read, Write },
        0x094 => _,
        /// SPI module clock 0.
        0x0A0 => _spi0_clk: u32 { Read, Write },
        /// SPI module clock 1.
        0x0A4 => _spi1_clk: u32 { Read, Write },
        0x0A8 => _,
        /// USB PHY clock & reset configuration (0x0CC).
        0x0CC => usb_clk_cfg: u32 { Read, Write },
        0x0D0 => _,
        /// DRAM clock configuration (clock source, divider, reset).
        0x0F4 => dram_clk_cfg: H3_DRAM_CLK::Register { Read, Write },
        0x0F8 => _,
        /// MBUS reset register.
        0x0FC => mbus_reset: u32 { Read, Write },
        /// DRAM gate register.
        0x100 => dram_gate: u32 { Read, Write },
        /// DE2 module clock configuration (0x104).
        0x104 => de_clk_cfg: u32 { Read, Write },
        0x108 => _,
        /// TCON0 / LCD0 module clock configuration (0x118).
        0x118 => lcd0_clk_cfg: u32 { Read, Write },
        /// TCON1 / LCD1 module clock configuration (0x11C).
        0x11C => lcd1_clk_cfg: u32 { Read, Write },
        0x120 => _,
        /// HDMI module clock configuration (0x150).
        0x150 => hdmi_clk_cfg: u32 { Read, Write },
        /// HDMI slow / DDC module clock configuration (0x154).
        0x154 => hdmi_slow_clk_cfg: u32 { Read, Write },
        0x158 => _,
        /// MBUS module clock configuration (0x15C).
        0x15C => mbus_clk_cfg: MBUS_CLK::Register { Read, Write },
        0x160 => _,
        /// PLL5 (DDR PLL) tuning configuration (0x260, H3/H5).
        0x260 => pll5_tuning_cfg: u32 { Read, Write },
        0x264 => _,
        /// Bus soft-reset register 0 (AHB1 resets: DMA, MMC, DRAM, etc.).
        0x2C0 => bus_reset0: u32 { Read, Write },
        /// Bus soft-reset register 1.
        0x2C4 => bus_reset1: u32 { Read, Write },
        0x2C8 => _,
        /// APB2 bus soft-reset register (UART, I2C resets).
        0x2D8 => apb2_reset: u32 { Read, Write },
        0x2DC => _,
        /// CCU security switch register.
        0x2F0 => ccu_sec_switch: H3_CCU_SEC_SWITCH::Register { Read, Write },
    }
}

/// H3 PLL6 (PERIPH0) frequency in Hz (`24 MHz * N * K / 2`).
pub fn h3_pll6_freq(ccu: sunxi_h3_ccu_regs::Real) -> u32 {
    use sunxi_h3_ccu_regs::Interface as _;
    let n = ccu.pll6_cfg().read(H3_PLL6_CFG::N) + 1;
    let k = ccu.pll6_cfg().read(H3_PLL6_CFG::K) + 1;
    24_000_000 * n * k / 2
}

register_bitfields! [u32,
    /// D1 PLL_CPUX configuration.
    ///
    /// freq = 24MHz * N  (N in bits [15:8], raw = N-1)
    ///
    /// Bits 31/30/29/27: EN, LDO_EN, LOCK_EN, OUT_EN.
    /// Bit 28: LOCK (read-only).
    pub D1_PLL_CPUX [
        /// Multiplier N (actual = raw + 1). Range: 12..90.
        N OFFSET(8) NUMBITS(8) [],
        /// Output gating enable (required for NCAT2).
        OUT_EN OFFSET(27) NUMBITS(1) [],
        /// Lock status (read-only). Polls to 1 when PLL is stable.
        LOCK OFFSET(28) NUMBITS(1) [],
        /// Lock enable — must be set for LOCK bit to function.
        LOCK_EN OFFSET(29) NUMBITS(1) [],
        /// LDO enable — must be set for NCAT2 PLLs.
        LDO_EN OFFSET(30) NUMBITS(1) [],
        /// PLL enable.
        EN OFFSET(31) NUMBITS(1) []
    ],
    /// D1 PLL_DDR0 configuration.
    ///
    /// freq = 24MHz * N  (DRAM clock = PLL_DDR0 / 2)
    ///
    /// Note: bits [10:8] (M0 pre-divider) and [1:0] (M1 pre-divider)
    /// must be zero for DDR3 operation. The N field at [15:8] covers
    /// the M0 bits; this is safe as long as M0 = 0 (which it must be).
    pub D1_PLL_DDR0 [
        /// Pre-divider M1 (bits [1:0]). Must be cleared for DDR3.
        M1 OFFSET(0) NUMBITS(2) [],
        /// Multiplier N (actual = raw + 1). Bits [15:8].
        /// Includes the M0 field at [10:8] which must be 0.
        N OFFSET(8) NUMBITS(8) [],
        /// Output gating enable.
        OUT_EN OFFSET(27) NUMBITS(1) [],
        /// Lock status (read-only).
        LOCK OFFSET(28) NUMBITS(1) [],
        /// Lock enable.
        LOCK_EN OFFSET(29) NUMBITS(1) [],
        /// LDO enable.
        LDO_EN OFFSET(30) NUMBITS(1) [],
        /// PLL enable.
        EN OFFSET(31) NUMBITS(1) []
    ],
    /// D1 PLL_PERIPH0 configuration.
    ///
    /// freq = 24MHz * N / div1 / div2 (PLL6 equivalent)
    /// Default: 0xe8216300 → N=100, P0=2 → 24*100/2 = 1200 MHz,
    /// output /2 = 600 MHz.
    pub D1_PLL_PERIPH0 [
        /// Factor M0 (bits [4:0]) — typically 0.
        M0 OFFSET(0) NUMBITS(5) [],
        /// Factor M1 (bit 1) — typically 0.
        M1 OFFSET(1) NUMBITS(1) [],
        /// Multiplier N (actual = raw + 1). Bits [15:8].
        N OFFSET(8) NUMBITS(8) [],
        /// Post-divider P0 (bits [18:16], actual = raw + 1).
        P0 OFFSET(16) NUMBITS(3) [],
        /// Post-divider P1 (bits [21:20]).
        P1 OFFSET(20) NUMBITS(2) [],
        /// Output gating enable.
        OUT_EN OFFSET(27) NUMBITS(1) [],
        /// Lock status (read-only).
        LOCK OFFSET(28) NUMBITS(1) [],
        /// Lock enable.
        LOCK_EN OFFSET(29) NUMBITS(1) [],
        /// LDO enable.
        LDO_EN OFFSET(30) NUMBITS(1) [],
        /// PLL enable.
        EN OFFSET(31) NUMBITS(1) []
    ],
    /// D1 DRAM clock configuration (CCU + 0x800).
    pub D1_DRAM_CLK [
        /// Clock divider M (actual = raw + 1).
        M OFFSET(0) NUMBITS(2) [],
        /// Clock divider N (actual = 2^raw).
        N OFFSET(8) NUMBITS(2) [],
        /// Clock source: 0=PLL_DDR0, 1=PLL_AUDIO1_DIV2, 2=PLL_PERIPH0_2X.
        CLK_SRC OFFSET(24) NUMBITS(3) [],
        /// SCLK gating enable.
        SCLK_GATE OFFSET(31) NUMBITS(1) []
    ],
    /// D1 DRAM bus gating + reset (CCU + 0x80C).
    pub D1_DRAM_BGR [
        /// DRAM bus clock gate.
        GATE OFFSET(0) NUMBITS(1) [],
        /// DRAM bus reset (active-high deassert).
        RST OFFSET(16) NUMBITS(1) []
    ],
    /// D1 MMC module clock configuration (one per MMC controller).
    ///
    /// Sources: 0=OSC24M, 1=PLL_PERIPH0, 2=PLL_PERIPH0_2X
    pub D1_MMC_CLK [
        /// Clock divider M (actual = raw + 1).
        M OFFSET(0) NUMBITS(4) [],
        /// Pre-divider N (actual = 2^raw).
        N OFFSET(8) NUMBITS(2) [],
        /// Clock source select.
        CLK_SRC OFFSET(24) NUMBITS(3) [
            Osc24M = 0,
            PllPeriph0 = 1,
            PllPeriph0_2x = 2
        ],
        /// Module clock enable.
        ENABLE OFFSET(31) NUMBITS(1) []
    ],
    /// D1 MMC bus gating + reset (CCU + 0x84C).
    ///
    /// Bits [2:0] = gate for MMC0/1/2.
    /// Bits [18:16] = reset for MMC0/1/2.
    pub D1_MMC_BGR [
        /// MMC0 bus clock gate.
        MMC0_GATE OFFSET(0) NUMBITS(1) [],
        /// MMC1 bus clock gate.
        MMC1_GATE OFFSET(1) NUMBITS(1) [],
        /// MMC2 bus clock gate.
        MMC2_GATE OFFSET(2) NUMBITS(1) [],
        /// MMC0 bus reset.
        MMC0_RST OFFSET(16) NUMBITS(1) [],
        /// MMC1 bus reset.
        MMC1_RST OFFSET(17) NUMBITS(1) [],
        /// MMC2 bus reset.
        MMC2_RST OFFSET(18) NUMBITS(1) []
    ],
    /// D1 UART bus gating + reset (CCU + 0x90C).
    ///
    /// Combined gate + reset register (NCAT2 style).
    /// Bits [5:0] = gate for UART0-5.
    /// Bits [21:16] = reset for UART0-5.
    pub D1_UART_BGR [
        /// UART0 bus clock gate.
        UART0_GATE OFFSET(0) NUMBITS(1) [],
        /// UART0 bus reset.
        UART0_RST OFFSET(16) NUMBITS(1) []
    ],
    /// D1 CPU AXI configuration (CCU + 0x500).
    pub D1_CPUX_AXI_CFG [
        /// M factor (bits [1:0]).
        FACTOR_M OFFSET(0) NUMBITS(2) [],
        /// N factor (bits [9:8]).
        FACTOR_N OFFSET(8) NUMBITS(2) [],
        /// Clock source select: 0=OSC24M, 1=CLK32K, 2=CLK16M_RC, 3=PLL_CPUX, 4=PLL_PERIPH0, 5=PLL_PERIPH0_2X.
        CLK_SRC OFFSET(24) NUMBITS(3) [
            Osc24M = 0,
            PllCpux = 3,
            PllPeriph0 = 4,
            PllPeriph0_2x = 5
        ]
    ],
    /// D1 PSI/AHB1/AHB2 configuration (CCU + 0x510).
    pub D1_PSI_CLK [
        /// M factor (bits [1:0], actual = raw + 1).
        FACTOR_M OFFSET(0) NUMBITS(2) [],
        /// N factor (bits [9:8], actual = 2^raw).
        FACTOR_N OFFSET(8) NUMBITS(2) [],
        /// Clock source: 0=OSC24M, 1=CLK32K, 2=CLK16M_RC, 3=PLL_PERIPH0.
        CLK_SRC OFFSET(24) NUMBITS(2) [
            Osc24M = 0,
            PllPeriph0 = 3
        ]
    ],
    /// D1 APB0 configuration (CCU + 0x520).
    pub D1_APB0_CLK [
        /// M factor (bits [4:0], actual = raw + 1).
        FACTOR_M OFFSET(0) NUMBITS(5) [],
        /// N factor (bits [9:8], actual = 2^raw).
        FACTOR_N OFFSET(8) NUMBITS(2) [],
        /// Clock source: 0=OSC24M, 1=CLK32K, 2=PSI, 3=PLL_PERIPH0.
        CLK_SRC OFFSET(24) NUMBITS(2) [
            Osc24M = 0,
            Psi = 2,
            PllPeriph0 = 3
        ]
    ],
    /// D1 APB1 configuration (CCU + 0x524).
    ///
    /// APB1 clocks UARTs and I2C on D1/T113.
    pub D1_APB1_CLK [
        /// M factor (bits [4:0], actual = raw + 1).
        FACTOR_M OFFSET(0) NUMBITS(5) [],
        /// N factor (bits [9:8], actual = 2^raw).
        FACTOR_N OFFSET(8) NUMBITS(2) [],
        /// Clock source: 0=OSC24M, 1=CLK32K, 2=PSI, 3=PLL_PERIPH0.
        CLK_SRC OFFSET(24) NUMBITS(2) [
            Osc24M = 0,
            Psi = 2,
            PllPeriph0 = 3
        ]
    ],
    /// D1 MBUS clock configuration (CCU + 0x540).
    pub D1_MBUS_CLK [
        /// Clock divider M (actual = raw + 1).
        M OFFSET(0) NUMBITS(4) [],
        /// Pre-divider N (actual = 2^raw).
        N OFFSET(8) NUMBITS(2) [],
        /// Clock source: 0=OSC24M, 1=PLL_PERIPH0_2X, 2=PLL_DDR0, 3=PLL_PERIPH0_800M.
        CLK_SRC OFFSET(24) NUMBITS(3) [
            Osc24M = 0,
            PllPeriph0_2x = 1,
            PllDdr0 = 2,
            PllPeriph0_800M = 3
        ],
        /// MBUS reset (active-high deassert).
        RST OFFSET(30) NUMBITS(1) [],
        /// Clock gate enable.
        GATE OFFSET(31) NUMBITS(1) []
    ],
    /// D1 RISC-V clock configuration (CCU + 0xD00).
    pub D1_RISCV_CLK [
        /// M factor (bits [4:0]).
        FACTOR_M OFFSET(0) NUMBITS(5) [],
        /// Clock source: 0=OSC24M, 1=CLK32K, 2=CLK16M_RC, 3=PLL_CPUX, 4=PLL_PERIPH0, 5=PLL_PERIPH0_2X, 6=PLL_PERIPH0_800M.
        CLK_SRC OFFSET(24) NUMBITS(3) [
            Osc24M = 0,
            PllCpux = 3,
            PllPeriph0 = 4,
            PllPeriph0_800M = 6
        ]
    ],
    /// D1 RISC-V gating (CCU + 0xD04).
    pub D1_RISCV_GATE [
        /// RISC-V clock gate.
        GATE OFFSET(31) NUMBITS(1) [],
        /// RISC-V reset.
        RST OFFSET(16) NUMBITS(1) []
    ]
];

register_map! {
    #![bus(MmioBus)]
    /// Allwinner D1/T113 CCU register block (base `0x0200_1000`).
    pub sunxi_d1_ccu_regs {
        /// PLL_CPUX configuration.
        0x000 => pll_cpux: D1_PLL_CPUX::Register { Read, Write },
        0x004 => _,
        /// PLL_DDR0 configuration.
        0x010 => pll_ddr0: D1_PLL_DDR0::Register { Read, Write },
        0x014 => _,
        /// PLL_PERIPH0 configuration.
        0x020 => pll_periph0: D1_PLL_PERIPH0::Register { Read, Write },
        0x024 => _,
        /// CPU/AXI clock configuration.
        0x500 => cpux_axi_cfg: D1_CPUX_AXI_CFG::Register { Read, Write },
        0x504 => _,
        /// PSI/AHB1/AHB2 clock configuration.
        0x510 => psi_clk: D1_PSI_CLK::Register { Read, Write },
        0x514 => _,
        /// APB0 clock configuration.
        0x520 => apb0_clk: D1_APB0_CLK::Register { Read, Write },
        /// APB1 clock configuration (UART/I2C source on D1).
        0x524 => apb1_clk: D1_APB1_CLK::Register { Read, Write },
        0x528 => _,
        /// MBUS clock configuration.
        0x540 => mbus_clk: D1_MBUS_CLK::Register { Read, Write },
        0x544 => _,
        /// MMC0 module clock.
        0x830 => mmc0_clk: D1_MMC_CLK::Register { Read, Write },
        /// MMC1 module clock.
        0x834 => mmc1_clk: D1_MMC_CLK::Register { Read, Write },
        /// MMC2 module clock.
        0x838 => mmc2_clk: D1_MMC_CLK::Register { Read, Write },
        0x83C => _,
        /// MMC bus gating + reset register.
        0x84C => mmc_bgr: D1_MMC_BGR::Register { Read, Write },
        // Note: DRAM_CLK is at offset 0x800 which falls inside this gap.
        // The DRAM driver accesses it via raw pointer from ccu_base instead,
        // since register_map! requires monotonic offsets.
        0x850 => _,
        /// UART bus gating + reset register.
        0x90C => uart_bgr: D1_UART_BGR::Register { Read, Write },
        0x910 => _,
        /// RISC-V clock configuration.
        0xD00 => riscv_clk: D1_RISCV_CLK::Register { Read, Write },
        /// RISC-V gating + reset.
        0xD04 => riscv_gate: D1_RISCV_GATE::Register { Read, Write },
    }
}

/// D1 PLL_PERIPH0 frequency in Hz (`24 MHz * N / P0 / 2`).
pub fn d1_pll_periph0_freq(ccu: sunxi_d1_ccu_regs::Real) -> u32 {
    use sunxi_d1_ccu_regs::Interface as _;
    let n = ccu.pll_periph0().read(D1_PLL_PERIPH0::N) + 1;
    let p0 = ccu.pll_periph0().read(D1_PLL_PERIPH0::P0) + 1;
    24_000_000 * n / p0 / 2
}
