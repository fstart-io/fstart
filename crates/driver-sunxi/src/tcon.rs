//! Allwinner TCON (Timing Controller / LCDC) driver (U-Boot `lcdc.c`).

use fstart_core::mmio::MmioBus;
use tock_registers::{Read, Write, register_bitfields, register_map};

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

register_map! {
    #![bus(MmioBus)]
    /// Allwinner TCON register block (e.g. `0x01c0_c000` on H3/H5 LCD0,
    /// `0x0651_5000` on H6 TCON_TV0, `0x0547_0000` on D1 TCON_TV0).
    sunxi_tcon_regs {
        /// Global control (offset 0x00, 32-bit).
        0x00 => ctrl: TCON_CTRL::Register { Read, Write },
        /// Interrupt control 0 (offset 0x04, 32-bit).
        0x04 => int0: u32 { Read, Write },
        0x08 => _,
        /// TCON0 dot clock control (offset 0x44, 32-bit).
        0x44 => tcon0_dclk: TCON0_DCLK::Register { Read, Write },
        0x48 => _,
        /// TCON0 IO tristate (offset 0x8c, 32-bit).
        0x8c => tcon0_io_tristate: u32 { Read, Write },
        /// TCON1 control (offset 0x90, 32-bit).
        0x90 => tcon1_ctrl: TCON1_CTRL::Register { Read, Write },
        /// TCON1 source resolution (offset 0x94, 32-bit).
        0x94 => tcon1_timing_source: u32 { Read, Write },
        /// TCON1 scaled resolution (offset 0x98, 32-bit).
        0x98 => tcon1_timing_scale: u32 { Read, Write },
        /// TCON1 output resolution (offset 0x9c, 32-bit).
        0x9c => tcon1_timing_out: u32 { Read, Write },
        /// TCON1 horizontal total & back porch (offset 0xa0, 32-bit).
        0xa0 => tcon1_timing_h: u32 { Read, Write },
        /// TCON1 vertical total & back porch (offset 0xa4, 32-bit).
        0xa4 => tcon1_timing_v: u32 { Read, Write },
        /// TCON1 sync pulse widths (offset 0xa8, 32-bit).
        0xa8 => tcon1_timing_sync: u32 { Read, Write },
        0xac => _,
        /// TCON1 IO tristate (offset 0xf4, 32-bit).
        0xf4 => tcon1_io_tristate: u32 { Read, Write },
    }
}
use sunxi_tcon_regs::Interface as _;

#[inline]
const fn xy_reg(x: u16, y: u16) -> u32 {
    (((x as u32) - 1) << 16) | ((y as u32) - 1)
}

pub struct SunxiTcon {
    base: usize,
}

impl SunxiTcon {
    pub const fn new(base: usize) -> Self {
        Self { base }
    }

    fn regs(&self) -> sunxi_tcon_regs::Real {
        // SAFETY: Caller supplies a valid TCON MMIO base.
        unsafe { sunxi_tcon_regs::Real::new(MmioBus::from_addr(self.base)) }
    }

    pub fn init(&self) {
        let r = self.regs();
        r.ctrl().set(0);
        r.int0().set(0);
        r.tcon0_dclk().modify(TCON0_DCLK::DCLK_EN.val(0));
        r.tcon0_io_tristate().set(0xffff_ffff);
        r.tcon1_io_tristate().set(0xffff_ffff);
    }

    pub fn set_tcon1_mode(&self, t: &DisplayTiming) {
        let r = self.regs();

        let vblank = u32::from(t.vfront_porch) + u32::from(t.vsync_len) + u32::from(t.vback_porch);
        let clk_delay = vblank.saturating_sub(2).min(30);

        r.tcon1_ctrl()
            .write(TCON1_CTRL::TCON1_EN::SET + TCON1_CTRL::CLK_DELAY.val(clk_delay));

        let xy = xy_reg(t.hactive, t.vactive);
        r.tcon1_timing_source().set(xy);
        r.tcon1_timing_scale().set(xy);
        r.tcon1_timing_out().set(xy);

        let hbp = u32::from(t.hsync_len) + u32::from(t.hback_porch);
        let htotal = u32::from(t.hactive) + u32::from(t.hfront_porch) + hbp;
        r.tcon1_timing_h().set(((htotal - 1) << 16) | (hbp - 1));

        let vbp = u32::from(t.vsync_len) + u32::from(t.vback_porch);
        let vtotal = (u32::from(t.vactive) + u32::from(t.vfront_porch) + vbp) * 2;
        r.tcon1_timing_v().set((vtotal << 16) | (vbp - 1));

        r.tcon1_timing_sync().set(xy_reg(t.hsync_len, t.vsync_len));
    }

    pub fn enable(&self) {
        self.regs().ctrl().modify(TCON_CTRL::TCON_EN::SET);
    }
}
