//! Allwinner A20 (sun7i) single-rank DDR3 DRAM controller driver (U-Boot `dram_sun4i.c`).

use core::cell::Cell;

use tock_registers::{Read, Write, register_bitfields, register_map};

use fstart_core::description::Range;
use fstart_core::mmio::{MmioBus, RegisterArrayExt as _};
use fstart_core::services::{MemoryInit, ServiceError};

use crate::a20_ccu::{A20_CCU_BASE, A20_DRAMC_BASE};
use crate::ccu_regs::{
    MBUS_CLK, PLL5_CFG, a20_pll5p_freq, a20_pll6_freq,
    sunxi_a20_ccu_regs::{self, Interface as _},
};

use fstart_arch::udelay;

register_bitfields! [u32,
    /// Controller Configuration Register.
    CCR [
        /// 1T command rate (vs default 2T).
        COMMAND_RATE_1T OFFSET(5) NUMBITS(1) [],
        /// DQS gating mode: 1 = passive window, 0 = active.
        DQS_GATE OFFSET(14) NUMBITS(1) [],
        /// DQS drift compensation enable.
        DQS_DRIFT_COMP OFFSET(17) NUMBITS(1) [],
        /// ITM (impedance trimming module) off.
        ITM_OFF OFFSET(28) NUMBITS(1) [],
        /// Hardware data training trigger.
        DATA_TRAINING OFFSET(30) NUMBITS(1) [],
        /// DRAM initialization trigger.
        INIT OFFSET(31) NUMBITS(1) []
    ],
    /// DRAM Configuration Register.
    DCR [
        /// Memory type: 0 = DDR2, 1 = DDR3.
        TYPE OFFSET(0) NUMBITS(1) [
            Ddr2 = 0,
            Ddr3 = 1
        ],
        /// Per-chip I/O width encoding (raw = io_width_bits / 8).
        IO_WIDTH OFFSET(1) NUMBITS(2) [],
        /// Chip density encoding (0 = 256Mb .. 5 = 8Gb).
        CHIP_DENSITY OFFSET(3) NUMBITS(3) [],
        /// Bus width encoding (raw = bus_width_bytes - 1).
        BUS_WIDTH OFFSET(6) NUMBITS(3) [],
        /// Rank select (raw = rank_num - 1).
        RANK_SEL OFFSET(10) NUMBITS(2) [],
        /// Send commands to all ranks.
        CMD_RANK_ALL OFFSET(12) NUMBITS(1) [],
        /// Address mapping mode: 0 = sequential, 1 = interleave.
        MODE OFFSET(13) NUMBITS(2) [
            Sequential = 0,
            Interleave = 1
        ]
    ],
    /// Controller Status Register.
    CSR [
        /// Data training error.
        DTERR OFFSET(20) NUMBITS(1) [],
        /// Data training iteration error.
        DTIERR OFFSET(21) NUMBITS(1) []
    ],
    /// Mode Configure Register.
    MCR [
        /// Normal mode configuration bits [1:0].
        MODE_NORM OFFSET(0) NUMBITS(2) [],
        /// DDR3 reset pin control.
        RESET OFFSET(12) NUMBITS(1) [],
        /// Mode enable bits [14:13].
        MODE_EN OFFSET(13) NUMBITS(2) [],
        /// DRAM clock output enable.
        DCLK_OUT OFFSET(16) NUMBITS(1) []
    ],
    /// Mode Register (MR0 for DDR3).
    MR [
        /// Burst length encoding.
        BURST_LENGTH OFFSET(0) NUMBITS(3) [],
        /// CAS latency (raw = CAS - 4).
        CAS_LAT OFFSET(4) NUMBITS(3) [],
        /// Write recovery time encoding.
        WRITE_RECOVERY OFFSET(9) NUMBITS(3) [],
        /// Active power-down mode.
        POWER_DOWN OFFSET(12) NUMBITS(1) []
    ],
    /// ZQ Calibration Control Register 0.
    ZQCR0 [
        /// Impedance divider program value.
        IMP_DIV OFFSET(20) NUMBITS(8) [],
        /// Use ZDATA directly instead of calibration.
        ZDEN OFFSET(28) NUMBITS(1) [],
        /// Start ZQ calibration.
        ZCAL OFFSET(31) NUMBITS(1) []
    ],
    /// ZQ Calibration Status Register.
    ZQSR [
        /// ZQ calibration done flag.
        ZDONE OFFSET(31) NUMBITS(1) []
    ],
    /// DLL Control Register (per-byte-lane).
    DLLCR [
        /// Active-low reset (0 = in reset, 1 = normal).
        NRESET OFFSET(30) NUMBITS(1) [],
        /// DLL disable (1 = disabled).
        DISABLE OFFSET(31) NUMBITS(1) []
    ]
];

register_map! {
    #![bus(MmioBus)]
    /// Allwinner A20 DRAM controller register block at `0x01C0_1000`.
    sunxi_dramc_regs {
        0x00 => ccr: CCR::Register { Read, Write },
        0x04 => dcr: DCR::Register { Read, Write },
        0x08 => iocr: u32 { Read, Write },
        0x0C => csr: CSR::Register { Read, Write },
        0x10 => drr: u32 { Read, Write },
        0x14 => tpr0: u32 { Read, Write },
        0x18 => tpr1: u32 { Read, Write },
        0x1C => tpr2: u32 { Read, Write },
        0x20 => gdllcr: u32 { Read, Write },
        0x24 => _,
        0x4C => rslr0: u32 { Read, Write },
        0x50 => rslr1: u32 { Read, Write },
        0x54 => _,
        0x5C => rdgr0: u32 { Read, Write },
        0x60 => rdgr1: u32 { Read, Write },
        0x64 => _,
        0x98 => odtcr: u32 { Read, Write },
        0x9C => dtr0: u32 { Read, Write },
        0xA0 => dtr1: u32 { Read, Write },
        0xA4 => dtar: u32 { Read, Write },
        0xA8 => zqcr0: ZQCR0::Register { Read, Write },
        0xAC => zqcr1: u32 { Read, Write },
        0xB0 => zqsr: ZQSR::Register { Read },
        0xB4 => idcr: u32 { Read, Write },
        0xB8 => _,
        0x1F0 => mr: MR::Register { Read, Write },
        0x1F4 => emr: u32 { Read, Write },
        0x1F8 => emr2: u32 { Read, Write },
        0x1FC => emr3: u32 { Read, Write },
        0x200 => dllctr: u32 { Read, Write },
        0x204 => dllcr: [DLLCR::Register; 5] { Read, Write },
        0x218 => dqtr0: u32 { Read, Write },
        0x21C => dqtr1: u32 { Read, Write },
        0x220 => dqtr2: u32 { Read, Write },
        0x224 => dqtr3: u32 { Read, Write },
        0x228 => dqstr: u32 { Read, Write },
        0x22C => dqsbtr: u32 { Read, Write },
        0x230 => mcr: MCR::Register { Read, Write },
        0x234 => _,
        0x23C => ppwrsctl: u32 { Read, Write },
        0x240 => apr: u32 { Read, Write },
        0x244 => pldtr: u32 { Read, Write },
        0x248 => _,
        // HPCR[0..31] — host port configuration registers.
        // Accessed via `write_hpcr()` helper (32 × u32, no bitfields).
        0x250 => _,
        0x2E0 => csel: u32 { Read, Write },
    }
}
use sunxi_dramc_regs::Interface as _;

const DRAM_BASE: usize = 0x4000_0000;

/// Maximum testable DRAM size (A20 has A0-A15 lines -> up to 2 GB).
const DRAM_MAX_SIZE: usize = 0x8000_0000;

/// IOCR ODT enable mask (bits [31:30] and [1:0]).
#[expect(
    clippy::identity_op,
    reason = "`x << 0` keeps the field positions readable"
)]
const IOCR_ODT_EN: u32 = (3 << 30) | (3 << 0);

const AHB_GATE_SDRAM: u32 = 1 << 14;
const AHB_GATE_DLL: u32 = 1 << 15;
const AHB_GATE_GPS: u32 = 1 << 26;

const GPS_CTRL_RESET: u32 = 1 << 0;
const GPS_CTRL_GATE: u32 = 1 << 1;

const MBUS_CLK_SRC_PLL6: u32 = 1;
const MBUS_CLK_SRC_PLL5: u32 = 2;

/// tRFC values in nanoseconds by density index (256Mb .. 8Gb).
const TRFC_DDR3: [u16; 6] = [90, 90, 110, 160, 300, 350];

/// Host port configuration values for sun7i (A20) from U-Boot `dram_sun4i.c`.
const HPCR_SUN7I: [u32; 32] = [
    0x0301, 0x0301, 0x0301, 0x0301, 0x0301, 0x0301, 0x0301, 0x0301, 0, 0, 0, 0, 0, 0, 0, 0, 0x1031,
    0x1031, 0x0735, 0x1035, 0x1035, 0x0731, 0x1031, 0x0735, 0x1035, 0x1031, 0x0731, 0x1035, 0x0001,
    0x1031, 0, 0x1031,
];

const POLL_TIMEOUT: u32 = 1_000_000;

#[derive(Debug, Clone, Copy)]
pub struct A20DramcConfig {
    pub clock: u32,
    pub mbus_clock: u32,
    pub zq: u32,
    pub odt_en: bool,
    pub cas: u32,
    pub tpr0: u32,
    pub tpr1: u32,
    pub tpr2: u32,
    pub tpr3: u32,
    pub tpr4: u32,
    pub emr1: u32,
    pub emr2: u32,
    pub emr3: u32,
    pub dqs_gating_delay: u32,
    pub active_windowing: bool,
}

pub struct A20Dramc {
    regs: sunxi_dramc_regs::Real,
    ccu: sunxi_a20_ccu_regs::Real,
    config: &'static A20DramcConfig,
    density: Cell<u32>,
    io_width: Cell<u32>,
    bus_width: Cell<u32>,
}

// SAFETY: early boot is single-threaded and accesses fixed MMIO.
unsafe impl Send for A20Dramc {}
// SAFETY: early boot is single-threaded and accesses fixed MMIO.
unsafe impl Sync for A20Dramc {}

impl A20Dramc {
    #[must_use]
    pub fn new_from_config(config: &'static A20DramcConfig) -> Self {
        Self {
            // SAFETY: A20 DRAMC and CCU have fixed physical MMIO mappings.
            regs: unsafe {
                sunxi_dramc_regs::Real::new(MmioBus::from_addr(A20_DRAMC_BASE as usize))
            },
            ccu: unsafe {
                sunxi_a20_ccu_regs::Real::new(MmioBus::from_addr(A20_CCU_BASE as usize))
            },
            config,
            density: Cell::new(0),
            io_width: Cell::new(0),
            bus_width: Cell::new(0),
        }
    }

    fn train(&mut self) -> Result<u64, ServiceError> {
        fstart_log::info!("DRAM: starting init");
        self.io_width.set(16);
        self.bus_width.set(32);
        self.density.set(8192);

        let mut size = self.dramc_init_helper();
        if size == 0 {
            self.bus_width.set(16);
            size = self.dramc_init_helper();
            if size == 0 {
                fstart_log::error!("DRAM: init failed");
                return Err(ServiceError::HardwareError);
            }
        }

        let actual_density =
            (size >> 17) * self.io_width.get() as u64 / self.bus_width.get() as u64;
        if actual_density != self.density.get() as u64 {
            self.density.set(actual_density as u32);
            size = self.dramc_init_helper();
            if size == 0 {
                return Err(ServiceError::HardwareError);
            }
        }

        fstart_log::info!("DRAM: {}MB", (size >> 20) as u32);
        Ok(size)
    }
}

impl MemoryInit for A20Dramc {
    type Input<'a> = ();
    type Output = Range;

    fn bring_up(&mut self, (): ()) -> Result<Range, ServiceError> {
        Ok(Range::new(DRAM_BASE as u64, self.train()?))
    }
}

impl A20Dramc {
    /// Returns detected RAM size in bytes, or 0 on failure.
    fn dramc_init_helper(&self) -> u64 {
        self.mctl_setup_dram_clock();
        self.mctl_disable_power_save();
        self.mctl_set_drive();
        self.dramc_clock_output_en(false);
        self.mctl_itm_disable();
        self.mctl_enable_dll0(self.config.tpr3);

        let density_enc = self.density_to_encoding(self.density.get());
        self.regs.dcr().write(
            DCR::TYPE::Ddr3
                + DCR::IO_WIDTH.val(self.io_width.get() / 8)
                + DCR::CHIP_DENSITY.val(density_enc)
                + DCR::BUS_WIDTH.val(self.bus_width.get() / 8 - 1)
                + DCR::RANK_SEL.val(0)
                + DCR::CMD_RANK_ALL::SET
                + DCR::MODE::Interleave,
        );

        self.dramc_clock_output_en(true);
        self.mctl_set_impedance();
        self.mctl_set_cke_delay();
        self.mctl_ddr3_reset();
        udelay(1);

        self.await_ccr_clear(CCR::INIT);
        self.mctl_enable_dllx(self.config.tpr3);
        self.dramc_set_autorefresh_cycle(density_enc);

        self.regs.tpr0().set(self.config.tpr0);
        self.regs.tpr1().set(self.config.tpr1);
        self.regs.tpr2().set(self.config.tpr2);

        self.regs.mr().write(
            MR::BURST_LENGTH.val(0)
                + MR::POWER_DOWN::SET // sun7i: active power-down
                + MR::CAS_LAT.val(self.config.cas - 4)
                + MR::WRITE_RECOVERY.val(self.ddr3_write_recovery()),
        );

        self.regs.emr().set(self.config.emr1);
        self.regs.emr2().set(self.config.emr2);
        self.regs.emr3().set(self.config.emr3);

        self.regs
            .ccr()
            .modify(CCR::DQS_DRIFT_COMP::CLEAR + CCR::DQS_GATE::SET);

        // sun7i: optional 1T command rate.
        if self.config.tpr4 & 0x1 != 0 {
            self.regs.ccr().modify(CCR::COMMAND_RATE_1T::SET);
        }

        self.mctl_ddr3_initialize();
        self.mctl_itm_enable();

        if !self.dramc_scan_readpipe() {
            return 0;
        }

        if self.config.dqs_gating_delay != 0 {
            self.mctl_set_dqs_gating_delay(0, self.config.dqs_gating_delay);
        }

        if self.config.active_windowing {
            self.regs.ccr().modify(CCR::DQS_GATE::CLEAR);
        } else {
            self.regs.ccr().modify(CCR::DQS_GATE::SET);
        }

        self.mctl_itm_reset();
        self.mctl_configure_hostport();
        self.get_ram_size()
    }
}

impl A20Dramc {
    fn await_ccr_clear(&self, field: tock_registers::fields::Field<u32, CCR::Register>) {
        for _ in 0..POLL_TIMEOUT {
            if self.regs.ccr().read(field) == 0 {
                return;
            }
            core::hint::spin_loop();
        }
    }

    fn await_zqsr_done(&self) {
        for _ in 0..POLL_TIMEOUT {
            if self.regs.zqsr().is_set(ZQSR::ZDONE) {
                return;
            }
            core::hint::spin_loop();
        }
    }

    fn write_hpcr(&self, index: usize, value: u32) {
        // SAFETY: HPCR[0..31] at offset 0x250 within the DRAMC register block.
        unsafe {
            fstart_core::mmio::write32(
                (A20_DRAMC_BASE as usize + 0x250 + index * 4) as *mut u32,
                value,
            );
        }
    }

    fn mctl_setup_dram_clock(&self) {
        let clk = self.config.clock;

        let (m_x, k_x, n_x) = if (540..552).contains(&clk) {
            (2u32, 3u32, 15u32)
        } else if (512..528).contains(&clk) {
            (3, 4, 16)
        } else if (496..504).contains(&clk) {
            (3, 2, 31)
        } else if (468..480).contains(&clk) {
            (2, 3, 13)
        } else if (396..408).contains(&clk) {
            (2, 3, 11)
        } else {
            (2, 2, clk / 24)
        };

        // Read-modify-write preserves LDO/BIAS/BW defaults.
        self.ccu.pll5_cfg().modify(
            PLL5_CFG::M.val(m_x - 1)
                + PLL5_CFG::K.val(k_x - 1)
                + PLL5_CFG::N.val(n_x)
                + PLL5_CFG::P.val(0)
                + PLL5_CFG::VCO_GAIN::CLEAR
                + PLL5_CFG::EN::SET,
        );
        udelay(5500);

        self.ccu.pll5_cfg().modify(PLL5_CFG::DDR_CLK::SET);

        // sun7i: reset GPS module (required for DRAM).
        let gps = self.ccu.gps_clk_cfg().get();
        self.ccu
            .gps_clk_cfg()
            .set(gps & !(GPS_CTRL_RESET | GPS_CTRL_GATE));
        let ahb = self.ccu.ahb_gate0().get();
        self.ccu.ahb_gate0().set(ahb | AHB_GATE_GPS);
        udelay(1);
        self.ccu.ahb_gate0().set(ahb & !AHB_GATE_GPS);

        let mbus_clk = if self.config.mbus_clock == 0 {
            300
        } else {
            self.config.mbus_clock
        };

        let pll5p_clk = self.get_pll5p_freq() / 1_000_000;
        let pll6_clk = self.get_pll6_freq() / 1_000_000;
        let pll6x_clk = pll6_clk * 2; // sun7i uses PLL6x2

        let pll6x_div = pll6x_clk.div_ceil(mbus_clk);
        let pll5p_div = pll5p_clk.div_ceil(mbus_clk);

        let pll6x_rate = pll6x_clk.checked_div(pll6x_div).unwrap_or(0);
        let pll5p_rate = pll5p_clk.checked_div(pll5p_div).unwrap_or(0);

        if pll6x_div <= 16 && pll6x_rate > pll5p_rate {
            self.ccu.mbus_clk_cfg().write(
                MBUS_CLK::GATE::SET
                    + MBUS_CLK::CLK_SRC.val(MBUS_CLK_SRC_PLL6)
                    + MBUS_CLK::N.val(0)
                    + MBUS_CLK::M.val(pll6x_div - 1),
            );
        } else {
            self.ccu.mbus_clk_cfg().write(
                MBUS_CLK::GATE::SET
                    + MBUS_CLK::CLK_SRC.val(MBUS_CLK_SRC_PLL5)
                    + MBUS_CLK::N.val(0)
                    + MBUS_CLK::M.val(pll5p_div - 1),
            );
        }

        // Cycle DRAMC and DLL AHB gates closed then open.
        let ahb = self.ccu.ahb_gate0().get();
        self.ccu
            .ahb_gate0()
            .set(ahb & !(AHB_GATE_SDRAM | AHB_GATE_DLL));
        udelay(22);
        self.ccu
            .ahb_gate0()
            .set(ahb | AHB_GATE_SDRAM | AHB_GATE_DLL);
        udelay(22);
    }

    fn get_pll5p_freq(&self) -> u32 {
        a20_pll5p_freq(self.ccu)
    }

    fn get_pll6_freq(&self) -> u32 {
        a20_pll6_freq(self.ccu)
    }

    /// Clear self-refresh state. Sun7i requires magic value 0x1651_0000.
    fn mctl_disable_power_save(&self) {
        self.regs.ppwrsctl().set(0x1651_0000);
    }

    fn mctl_set_drive(&self) {
        let mcr = self.regs.mcr().get();
        // sun7i: clear MODE_NORM[1:0] and bits [29:28], set MODE_EN[14:13] and bits [11:2].
        let mcr = (mcr & !(0x3 | (0x3 << 28))) | ((0x3 << 13) | 0xffc);
        self.regs.mcr().set(mcr);
    }

    fn dramc_clock_output_en(&self, on: bool) {
        if on {
            self.regs.mcr().modify(MCR::DCLK_OUT::SET);
        } else {
            self.regs.mcr().modify(MCR::DCLK_OUT::CLEAR);
        }
    }

    fn mctl_itm_disable(&self) {
        self.regs.ccr().modify(CCR::INIT::CLEAR + CCR::ITM_OFF::SET);
    }

    fn mctl_itm_enable(&self) {
        self.regs.ccr().modify(CCR::ITM_OFF::CLEAR);
    }

    fn mctl_itm_reset(&self) {
        self.mctl_itm_disable();
        udelay(1);
        self.mctl_itm_enable();
        udelay(1);
    }

    fn mctl_get_number_of_lanes(&self) -> u32 {
        // DCR BUS_WIDTH: 3 = 32-bit (4 lanes), 1 = 16-bit (2 lanes).
        if self.regs.dcr().read(DCR::BUS_WIDTH) == 3 {
            4
        } else {
            2
        }
    }

    /// Phase bits in DLLCR[0] are at [11:6] (6 bits from tpr3[21:16]).
    fn mctl_enable_dll0(&self, phase: u32) {
        let dll = self.regs.dllcr().at(0);
        let val = dll.get();
        dll.set((val & !(0x3f << 6)) | (((phase >> 16) & 0x3f) << 6));

        // Disable & assert NRESET -> deassert DISABLE -> release NRESET.
        let val = dll.get();
        dll.set((val & !(1 << 30)) | (1 << 31));
        udelay(2);

        let val = dll.get();
        dll.set(val & !((1 << 30) | (1 << 31)));
        udelay(22);

        let val = dll.get();
        dll.set((val & !(1 << 31)) | (1 << 30));
        udelay(22);
    }

    /// Phase bits in DLLCR[1..4] are at [17:14] (4 bits per lane from tpr3).
    fn mctl_enable_dllx(&self, phase: u32) {
        let n_lanes = self.mctl_get_number_of_lanes();
        let mut ph = phase;

        for i in 1..=n_lanes {
            let val = self.regs.dllcr().at(i as usize).get();
            let val = (val & !(0xf << 14)) | ((ph & 0xf) << 14);
            let val = (val & !(1 << 30)) | (1 << 31);
            self.regs.dllcr().at(i as usize).set(val);
            ph >>= 4;
        }
        udelay(2);

        for i in 1..=n_lanes {
            let val = self.regs.dllcr().at(i as usize).get();
            self.regs
                .dllcr()
                .at(i as usize)
                .set(val & !((1 << 30) | (1 << 31)));
        }
        udelay(22);

        for i in 1..=n_lanes {
            let val = self.regs.dllcr().at(i as usize).get();
            self.regs
                .dllcr()
                .at(i as usize)
                .set((val & !(1 << 31)) | (1 << 30));
        }
        udelay(22);
    }

    fn mctl_set_impedance(&self) {
        let zprog = self.config.zq & 0xFF;
        let zdata = (self.config.zq >> 8) & 0xF_FFFF;

        if !self.config.odt_en {
            return;
        }

        // sun7i magic: required to avoid deadlock when enabling ODT in IOCR.
        self.regs.zqcr1().set((1 << 24) | (1 << 1));

        self.regs.zqcr0().modify(ZQCR0::ZCAL::CLEAR);

        if zdata != 0 {
            self.regs
                .zqcr0()
                .write(ZQCR0::ZDEN::SET + ZQCR0::IMP_DIV.val(0));
            let val = self.regs.zqcr0().get() | zdata;
            self.regs.zqcr0().set(val);
        } else {
            self.regs
                .zqcr0()
                .write(ZQCR0::ZCAL::SET + ZQCR0::IMP_DIV.val(zprog));
            self.await_zqsr_done();
        }

        self.regs.zqcr0().modify(ZQCR0::ZCAL::CLEAR);
        self.regs.iocr().set(IOCR_ODT_EN);
    }

    /// Set CKE delay to maximum (0x1ffff) per Allwinner boot0.
    fn mctl_set_cke_delay(&self) {
        let val = self.regs.idcr().get();
        self.regs.idcr().set(val | 0x1_ffff);
    }

    fn mctl_ddr3_reset(&self) {
        self.regs.mcr().modify(MCR::RESET::CLEAR);
        udelay(200);
        self.regs.mcr().modify(MCR::RESET::SET);
        // DDR3 spec: wait 500 us after RESET de-assert before CKE goes high.
        udelay(500);
    }

    fn mctl_ddr3_initialize(&self) {
        self.regs.ccr().modify(CCR::INIT::SET);
        self.await_ccr_clear(CCR::INIT);
    }

    fn dramc_set_autorefresh_cycle(&self, density: u32) {
        let clk = self.config.clock;
        let density_idx = density.min(5) as usize;
        let trfc = (TRFC_DDR3[density_idx] as u32 * clk).div_ceil(1000);
        let trefi = (7987 * clk) >> 10; // <= 7.8 us
        // DRR: tRFC in [7:0], tREFI in [23:8].
        self.regs.drr().set((trefi << 8) | (trfc & 0xFF));
    }

    fn ddr3_write_recovery(&self) -> u32 {
        let twr_ck = (15 * self.config.clock).div_ceil(1000); // tWR = 15 ns (DDR3 spec)
        if twr_ck < 5 {
            1
        } else if twr_ck <= 8 {
            twr_ck - 4
        } else if twr_ck <= 10 {
            5
        } else {
            6
        }
    }

    fn dramc_scan_readpipe(&self) -> bool {
        self.regs
            .csr()
            .modify(CSR::DTERR::CLEAR + CSR::DTIERR::CLEAR);
        self.regs.ccr().modify(CCR::DATA_TRAINING::SET);
        self.await_ccr_clear(CCR::DATA_TRAINING);

        let failed = self.regs.csr().is_set(CSR::DTERR) || self.regs.csr().is_set(CSR::DTIERR);
        !failed
    }

    /// Each byte in `delay` encodes one lane: bits [7:2] = system latency, bits [1:0] = phase select.
    fn mctl_set_dqs_gating_delay(&self, rank: u32, delay: u32) {
        let n_lanes = self.mctl_get_number_of_lanes();
        if rank == 0 {
            set_dqs_gating_delay_regs(self.regs.rslr0(), self.regs.rdgr0(), n_lanes, delay);
        } else {
            set_dqs_gating_delay_regs(self.regs.rslr1(), self.regs.rdgr1(), n_lanes, delay);
        }
    }

    fn mctl_configure_hostport(&self) {
        for (i, &val) in HPCR_SUN7I.iter().enumerate() {
            self.write_hpcr(i, val);
        }
    }

    fn density_to_encoding(&self, density_mb: u32) -> u32 {
        match density_mb {
            256 => 0,
            512 => 1,
            1024 => 2,
            2048 => 3,
            4096 => 4,
            8192 => 5,
            _ => 0,
        }
    }

    /// Detect DRAM size via U-Boot's `get_ram_size` algorithm: write `~cnt` at
    /// descending power-of-2 word offsets (descending order is required so low
    /// addresses overwrite aliased high writes), write 0 at base, then read
    /// ascending until the first mismatch reveals the wrap boundary.
    fn get_ram_size(&self) -> u64 {
        let base = DRAM_BASE as *mut u32;
        let max_words = DRAM_MAX_SIZE / core::mem::size_of::<u32>();

        let mut cnt = max_words >> 1;
        while cnt > 0 {
            // SAFETY: testing DRAM addresses within the declared memory region.
            // Even if the physical address wraps/aliases, the write is safe.
            unsafe {
                fstart_core::mmio::write32(base.add(cnt), !(cnt as u32));
            }
            cnt >>= 1;
        }

        unsafe { fstart_core::mmio::write32(base, 0u32) };

        let base_val = unsafe { fstart_core::mmio::read32(base) };
        if base_val != 0 {
            return 0;
        }

        cnt = 1;
        while cnt < max_words {
            let read = unsafe { fstart_core::mmio::read32(base.add(cnt)) };
            if read != !(cnt as u32) {
                return (cnt as u64) * core::mem::size_of::<u32>() as u64;
            }
            cnt <<= 1;
        }

        DRAM_MAX_SIZE as u64
    }
}

fn set_dqs_gating_delay_regs(
    slr_reg: impl Read<DataType = u32> + Write + Copy,
    dgr_reg: impl Read<DataType = u32> + Write + Copy,
    n_lanes: u32,
    delay: u32,
) {
    let mut slr = slr_reg.get();
    let mut dgr = dgr_reg.get();
    for lane in 0..n_lanes {
        let tmp = delay >> (lane * 8);
        slr &= !(7 << (lane * 3));
        slr |= ((tmp >> 2) & 7) << (lane * 3);
        dgr &= !(3 << (lane * 2));
        dgr |= (tmp & 3) << (lane * 2);
    }
    slr_reg.set(slr);
    dgr_reg.set(dgr);
}
