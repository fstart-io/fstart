//! Allwinner HDMI PHY driver.
//!
//! Currently implements the direct-MMIO PHY shared by H3, H5, A64, and A83T
//! (offset `+0x10000` from the DW-HDMI controller base). H6/D1 PHYs can live
//! alongside in this module.
//!
//! Reference: U-Boot `drivers/video/sunxi/sunxi_dw_hdmi.c`.

use fstart_core::mmio::{MmioReadOnly, MmioReadWrite};
use tock_registers::interfaces::{Readable, Writeable};
use tock_registers::register_structs;

use crate::dw_hdmi::{DisplayTiming, DwHdmi};

/// Magic value written to `read_en` to enable reads from the H3/H5 DW-HDMI core.
const READ_EN_MAGIC: u32 = 0x5452_4545; // "TREE"
/// Magic value written to `unscramble` to descramble H3/H5 DW-HDMI offsets.
const UNSCRAMBLE_MAGIC: u32 = 0x4249_4E47; // "BING"

register_structs! {
    /// Allwinner H3/H5/A64/A83T HDMI PHY register block (`hdmi_base + 0x10000`).
    SunxiH3HdmiPhyRegs {
        /// Sync polarity control (offset 0x00, 32-bit).
        (0x00 => pol: MmioReadWrite<u32>),
        (0x04 => _res0: [u8; 0x0c]),
        /// Controller read-enable magic register (offset 0x10, 32-bit).
        (0x10 => read_en: MmioReadWrite<u32>),
        /// Controller register-offset unscramble magic (offset 0x14, 32-bit).
        (0x14 => unscramble: MmioReadWrite<u32>),
        (0x18 => _res1: [u8; 0x08]),
        /// PHY control register (offset 0x20, 32-bit).
        (0x20 => ctrl: MmioReadWrite<u32>),
        /// PHY analog tuning 1 (offset 0x24, 32-bit).
        (0x24 => unk1: MmioReadWrite<u32>),
        /// PHY analog tuning 2 (offset 0x28, 32-bit).
        (0x28 => unk2: MmioReadWrite<u32>),
        /// PHY PLL control (offset 0x2c, 32-bit).
        (0x2c => pll: MmioReadWrite<u32>),
        /// PHY clock divider control (offset 0x30, 32-bit).
        (0x30 => clk: MmioReadWrite<u32>),
        /// PHY analog tuning 3 (offset 0x34, 32-bit).
        (0x34 => unk3: MmioReadWrite<u32>),
        /// PHY calibration & ready status (offset 0x38, 32-bit).
        (0x38 => status: MmioReadOnly<u32>),
        (0x3c => @END),
    }
}

/// Direct-MMIO HDMI PHY for Allwinner H3, H5, A64, and A83T.
pub struct SunxiH3HdmiPhy {
    base: usize,
}

impl SunxiH3HdmiPhy {
    /// Construct from the PHY MMIO base (`hdmi_base + 0x10000`).
    ///
    /// # Safety
    ///
    /// `base` must point to a valid, exclusively managed H3/H5/A64/A83T HDMI
    /// PHY MMIO register block.
    pub const unsafe fn new(base: usize) -> Self {
        Self { base }
    }

    fn regs(&self) -> &SunxiH3HdmiPhyRegs {
        // SAFETY: Caller supplies the fixed SoC HDMI PHY MMIO base.
        unsafe { &*(self.base as *const SunxiH3HdmiPhyRegs) }
    }

    /// Power up the PHY, calibrate the internal PLL, and unlock/descramble
    /// the adjacent DW-HDMI controller registers.
    pub fn init(&self) {
        let phy = self.regs();

        phy.ctrl.set(0);
        phy.ctrl.set(phy.ctrl.get() | (1 << 0));
        fstart_arch::udelay(5);
        phy.ctrl.set(phy.ctrl.get() | (1 << 16));
        phy.ctrl.set(phy.ctrl.get() | (1 << 1));
        fstart_arch::udelay(10);
        phy.ctrl.set(phy.ctrl.get() | (1 << 2));
        fstart_arch::udelay(5);
        phy.ctrl.set(phy.ctrl.get() | (1 << 3));
        fstart_arch::udelay(40);
        phy.ctrl.set(phy.ctrl.get() | (1 << 19));
        fstart_arch::udelay(100);
        phy.ctrl.set(phy.ctrl.get() | (1 << 18));
        phy.ctrl.set(phy.ctrl.get() | (7 << 4));

        // Poll PHY ready bit (bit 7) up to 2 ms (Allwinner BSP continues on timeout).
        for _ in 0..200 {
            if phy.status.get() & 0x80 != 0 {
                break;
            }
            fstart_arch::udelay(10);
        }

        phy.ctrl.set(phy.ctrl.get() | (0xf << 8));
        phy.ctrl.set(phy.ctrl.get() | (1 << 7));

        phy.pll.set(0x39dc_5040);
        phy.clk.set(0x8008_4343);
        fstart_arch::udelay(10_000);
        phy.unk3.set(1);
        phy.pll.set(phy.pll.get() | (1 << 25));
        fstart_arch::udelay(100_000);
        let cal = (phy.status.get() & 0x1_f800) >> 11;
        phy.pll.set(phy.pll.get() | (1 << 31) | (1 << 30) | cal);
        phy.ctrl.set(0x01ff_0f7f);
        phy.unk1.set(0x8063_9000);
        phy.unk2.set(0x0f81_c405);

        // Unlock DW-HDMI reads and descramble register offsets.
        phy.read_en.set(READ_EN_MAGIC);
        phy.unscramble.set(UNSCRAMBLE_MAGIC);
    }

    /// Program the PHY PLL and analog parameters for `pixel_clock_hz` and `phy_div`.
    pub fn configure(&self, pixel_clock_hz: u32, phy_div: u32) {
        let phy = self.regs();
        let div_bits = (phy_div.saturating_sub(1)) & 0x0f;

        if pixel_clock_hz > 148_500_000 {
            // Divider band 1 (> 148.5 MHz).
            phy.pll.set(0x30dc_5fc0);
            phy.clk.set(0x8008_63c0 | div_bits);
            fstart_arch::udelay(10_000);
            phy.unk3.set(1);
            phy.pll.set(phy.pll.get() | (1 << 25));
            fstart_arch::udelay(200_000);
            let cal = (phy.status.get() & 0x1_f800) >> 11;
            let adj = if cal < 0x3d { cal + 2 } else { 0x3f };
            phy.pll.set(phy.pll.get() | (1 << 31) | (1 << 30) | adj);
            fstart_arch::udelay(100_000);
            phy.ctrl.set(0x01ff_ff7f);
            phy.unk1.set(0x8063_b000);
            phy.unk2.set(0x0f82_46b5);
        } else {
            let (clk_base, unk1, unk2) = if pixel_clock_hz <= 27_000_000 {
                (0x8008_4300, 0x8063_b000, 0x0f81_c405)
            } else if pixel_clock_hz <= 74_250_000 {
                (0x8008_4340, 0x8063_b000, 0x0f81_c405)
            } else {
                (0x8008_4380, 0x8063_a800, 0x0f81_c485)
            };

            phy.pll.set(0x39dc_5040);
            phy.clk.set(clk_base | div_bits);
            fstart_arch::udelay(10_000);
            phy.unk3.set(1);
            phy.pll.set(phy.pll.get() | (1 << 25));
            fstart_arch::udelay(100_000);
            let cal = (phy.status.get() & 0x1_f800) >> 11;
            phy.pll.set(phy.pll.get() | (1 << 31) | (1 << 30) | cal);
            phy.ctrl.set(0x01ff_ff7f);
            phy.unk1.set(unk1);
            phy.unk2.set(unk2);
        }
    }

    /// Set sync polarities, enable TMDS outputs, and re-scramble the controller
    /// offsets so Linux's `sun8i-dw-hdmi` driver sees the hardware reset state.
    pub fn enable(&self, hdmi: &DwHdmi, timing: &DisplayTiming) {
        let phy = self.regs();
        let mut pol = phy.pol.get() & !0x300;
        if !timing.vsync_positive {
            pol |= 0x200;
        }
        if !timing.hsync_positive {
            pol |= 0x100;
        }
        phy.pol.set(pol);

        // Enable TMDS data/clock output drivers.
        phy.ctrl.set(phy.ctrl.get() | (0xf << 12));

        // Dummy read ensures previous DW-HDMI write completes before re-scrambling.
        let _ = hdmi.read(0);
        phy.unscramble.set(0);
    }
}
