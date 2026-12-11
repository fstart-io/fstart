//! Allwinner TCON (Timing Controller / LCDC) driver.
//!
//! Shared across Allwinner sunxi SoCs (H3, H5, A64, H6, D1) for driving
//! HDMI via the TCON1 (TV) timing generator channel.
//!
//! Reference: U-Boot `drivers/video/sunxi/lcdc.c`.

use fstart_core::mmio::MmioReadWrite;
use tock_registers::interfaces::{ReadWriteable, Writeable};
use tock_registers::{register_bitfields, register_structs};

use crate::dw_hdmi::DisplayTiming;

register_bitfields![u32,
    /// TCON global control register (offset 0x00, 32-bit).
    TCON_CTRL [
        TCON_EN OFFSET(31) NUMBITS(1) []
    ],
    /// TCON0 dot clock control register (offset 0x44, 32-bit).
    TCON0_DCLK [
        DCLK_EN OFFSET(28) NUMBITS(4) []
    ],
    /// TCON1 (TV/HDMI) control register (offset 0x90, 32-bit).
    TCON1_CTRL [
        CLK_DELAY OFFSET(4) NUMBITS(5) [],
        TCON1_EN OFFSET(31) NUMBITS(1) []
    ]
];

register_structs! {
    /// Allwinner TCON register block (e.g. `0x01c0_c000` on H3/H5 LCD0,
    /// `0x0651_5000` on H6 TCON_TV0, `0x0547_0000` on D1 TCON_TV0).
    SunxiTconRegs {
        /// Global control (offset 0x00, 32-bit).
        (0x00 => ctrl: MmioReadWrite<u32, TCON_CTRL::Register>),
        /// Interrupt control 0 (offset 0x04, 32-bit).
        (0x04 => int0: MmioReadWrite<u32>),
        (0x08 => _res0: [u8; 0x3c]),
        /// TCON0 dot clock control (offset 0x44, 32-bit).
        (0x44 => tcon0_dclk: MmioReadWrite<u32, TCON0_DCLK::Register>),
        (0x48 => _res1: [u8; 0x44]),
        /// TCON0 IO tristate (offset 0x8c, 32-bit).
        (0x8c => tcon0_io_tristate: MmioReadWrite<u32>),
        /// TCON1 control (offset 0x90, 32-bit).
        (0x90 => tcon1_ctrl: MmioReadWrite<u32, TCON1_CTRL::Register>),
        /// TCON1 source resolution (offset 0x94, 32-bit).
        (0x94 => tcon1_timing_source: MmioReadWrite<u32>),
        /// TCON1 scaled resolution (offset 0x98, 32-bit).
        (0x98 => tcon1_timing_scale: MmioReadWrite<u32>),
        /// TCON1 output resolution (offset 0x9c, 32-bit).
        (0x9c => tcon1_timing_out: MmioReadWrite<u32>),
        /// TCON1 horizontal total & back porch (offset 0xa0, 32-bit).
        (0xa0 => tcon1_timing_h: MmioReadWrite<u32>),
        /// TCON1 vertical total & back porch (offset 0xa4, 32-bit).
        (0xa4 => tcon1_timing_v: MmioReadWrite<u32>),
        /// TCON1 sync pulse widths (offset 0xa8, 32-bit).
        (0xa8 => tcon1_timing_sync: MmioReadWrite<u32>),
        (0xac => _res2: [u8; 0x48]),
        /// TCON1 IO tristate (offset 0xf4, 32-bit).
        (0xf4 => tcon1_io_tristate: MmioReadWrite<u32>),
        (0xf8 => @END),
    }
}

#[inline]
const fn xy_reg(x: u16, y: u16) -> u32 {
    (((x as u32) - 1) << 16) | ((y as u32) - 1)
}

/// Allwinner TCON timing controller handle.
pub struct SunxiTcon {
    base: usize,
}

impl SunxiTcon {
    pub const fn new(base: usize) -> Self {
        Self { base }
    }

    fn regs(&self) -> &SunxiTconRegs {
        // SAFETY: Caller supplies a valid TCON MMIO base.
        unsafe { &*(self.base as *const SunxiTconRegs) }
    }

    /// Reset TCON state, mask interrupts, and tristate external pins.
    pub fn init(&self) {
        let r = self.regs();
        r.ctrl.set(0);
        r.int0.set(0);
        r.tcon0_dclk.modify(TCON0_DCLK::DCLK_EN.val(0));
        r.tcon0_io_tristate.set(0xffff_ffff);
        r.tcon1_io_tristate.set(0xffff_ffff);
    }

    /// Program the TCON1 (TV/HDMI) timing generator for a progressive mode.
    pub fn set_tcon1_mode(&self, t: &DisplayTiming) {
        let r = self.regs();

        let vblank = u32::from(t.vfront_porch) + u32::from(t.vsync_len) + u32::from(t.vback_porch);
        let clk_delay = vblank.saturating_sub(2).min(30);

        r.tcon1_ctrl
            .write(TCON1_CTRL::TCON1_EN::SET + TCON1_CTRL::CLK_DELAY.val(clk_delay));

        let xy = xy_reg(t.hactive, t.vactive);
        r.tcon1_timing_source.set(xy);
        r.tcon1_timing_scale.set(xy);
        r.tcon1_timing_out.set(xy);

        let hbp = u32::from(t.hsync_len) + u32::from(t.hback_porch);
        let htotal = u32::from(t.hactive) + u32::from(t.hfront_porch) + hbp;
        r.tcon1_timing_h.set(((htotal - 1) << 16) | (hbp - 1));

        let vbp = u32::from(t.vsync_len) + u32::from(t.vback_porch);
        let vtotal = (u32::from(t.vactive) + u32::from(t.vfront_porch) + vbp) * 2;
        r.tcon1_timing_v.set((vtotal << 16) | (vbp - 1));

        r.tcon1_timing_sync.set(xy_reg(t.hsync_len, t.vsync_len));
    }

    /// Enable the TCON global timing generator.
    pub fn enable(&self) {
        self.regs().ctrl.modify(TCON_CTRL::TCON_EN::SET);
    }
}
