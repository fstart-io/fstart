//! Synopsys DesignWare HDMI transmitter (DW-HDMI) core driver.
//!
//! Hardware-neutral across Allwinner H3/H5/A64 (byte-spaced, scrambled until
//! unlocked by the PHY), H6/D1 (byte-spaced, unscrambled), and other SoCs
//! (32-bit spaced via `reg_shift = 2`).
//!
//! Reference: U-Boot `drivers/video/dw_hdmi.c`.

use fstart_core::mmio::{read8, read32, write8, write32};

/// Video mode timing used across DE2, TCON, and DW-HDMI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayTiming {
    pub pixel_clock_hz: u32,
    pub hactive: u16,
    pub hfront_porch: u16,
    pub hsync_len: u16,
    pub hback_porch: u16,
    pub vactive: u16,
    pub vfront_porch: u16,
    pub vsync_len: u16,
    pub vback_porch: u16,
    pub hsync_positive: bool,
    pub vsync_positive: bool,
    /// True if the sink advertises CEA-861 HDMI capability; false selects DVI.
    pub hdmi_monitor: bool,
}

impl DisplayTiming {
    /// CEA-861 1280×720@60 Hz (74.25 MHz) — safe universal HDMI/DVI fallback.
    pub const CEA_720P60: Self = Self {
        pixel_clock_hz: 74_250_000,
        hactive: 1280,
        hfront_porch: 110,
        hsync_len: 40,
        hback_porch: 220,
        vactive: 720,
        vfront_porch: 5,
        vsync_len: 5,
        vback_porch: 20,
        hsync_positive: true,
        vsync_positive: true,
        hdmi_monitor: false,
    };

    /// CEA-861 1920×1080@60 Hz (148.5 MHz).
    pub const CEA_1080P60: Self = Self {
        pixel_clock_hz: 148_500_000,
        hactive: 1920,
        hfront_porch: 88,
        hsync_len: 44,
        hback_porch: 148,
        vactive: 1080,
        vfront_porch: 4,
        vsync_len: 5,
        vback_porch: 36,
        hsync_positive: true,
        vsync_positive: true,
        hdmi_monitor: false,
    };

    /// Parse the preferred progressive timing from an EDID 1.3/1.4 block 0
    /// (and optional CEA-861 extension block 1 to detect HDMI vs DVI).
    ///
    /// Rejects interlaced modes, resolutions exceeding `max_width x max_height`,
    /// or pixel clocks above `max_clock_hz`.
    pub fn from_edid(
        block0: &[u8; 128],
        block1: Option<&[u8; 128]>,
        max_width: u16,
        max_height: u16,
        max_clock_hz: u32,
    ) -> Option<Self> {
        const EDID_HEADER: [u8; 8] = [0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00];
        if block0[..8] != EDID_HEADER {
            return None;
        }
        if block0.iter().fold(0u8, |acc, &b| acc.wrapping_add(b)) != 0 {
            return None;
        }

        let hdmi_monitor = block1.is_some_and(edid_ext_has_hdmi);

        // Scan the four 18-byte Detailed Timing Descriptors (bytes 54..126) for
        // the first valid progressive mode within our framebuffer/clock budget.
        for i in 0..4 {
            let d = &block0[54 + i * 18..54 + (i + 1) * 18];
            let pixclk_10khz = u16::from_le_bytes([d[0], d[1]]);
            if pixclk_10khz == 0 {
                continue; // Monitor descriptor, not a timing descriptor.
            }
            let flags = d[17];
            if flags & 0x80 != 0 {
                continue; // Interlaced.
            }
            if (flags & 0x18) != 0x18 {
                continue; // Require digital separate sync.
            }

            let pixel_clock_hz = u32::from(pixclk_10khz) * 10_000;
            let hactive = u16::from(d[2]) | (u16::from(d[4] & 0xf0) << 4);
            let hblank = u16::from(d[3]) | (u16::from(d[4] & 0x0f) << 8);
            let vactive = u16::from(d[5]) | (u16::from(d[7] & 0xf0) << 4);
            let vblank = u16::from(d[6]) | (u16::from(d[7] & 0x0f) << 8);

            let hfront_porch = u16::from(d[8]) | (u16::from(d[11] & 0xc0) << 2);
            let hsync_len = u16::from(d[9]) | (u16::from(d[11] & 0x30) << 4);
            let vfront_porch = u16::from(d[10] >> 4) | (u16::from(d[11] & 0x0c) << 2);
            let vsync_len = u16::from(d[10] & 0x0f) | (u16::from(d[11] & 0x03) << 4);

            let Some(hback_porch) = hblank.checked_sub(hfront_porch + hsync_len) else {
                continue;
            };
            let Some(vback_porch) = vblank.checked_sub(vfront_porch + vsync_len) else {
                continue;
            };

            if hactive < 640
                || vactive < 480
                || hactive > max_width
                || vactive > max_height
                || vblank > 255
                || pixel_clock_hz < 25_000_000
                || pixel_clock_hz > max_clock_hz
            {
                continue;
            }

            // Digital separate sync (bits [4:3] == 0b11): bit 1 = HSYNC+, bit 2 = VSYNC+.
            let hsync_positive = (flags & 0x02) != 0;
            let vsync_positive = (flags & 0x04) != 0;

            return Some(Self {
                pixel_clock_hz,
                hactive,
                hfront_porch,
                hsync_len,
                hback_porch,
                vactive,
                vfront_porch,
                vsync_len,
                vback_porch,
                hsync_positive,
                vsync_positive,
                hdmi_monitor,
            });
        }
        None
    }
}

/// Check whether a CEA-861 EDID extension block contains the HDMI Licensing
/// LLC IEEE registration identifier (`0x000C03`).
fn edid_ext_has_hdmi(ext: &[u8; 128]) -> bool {
    if ext[0] != 0x02 || ext.iter().fold(0u8, |acc, &b| acc.wrapping_add(b)) != 0 {
        return false;
    }
    let dtd_start = usize::from(ext[2]).min(127);
    let mut pos = 4usize;
    while pos < dtd_start {
        let header = ext[pos];
        let tag = header >> 5;
        let len = usize::from(header & 0x1f);
        if pos + 1 + len > dtd_start {
            break;
        }
        // Vendor-Specific Data Block (tag 3) with HDMI OUI 03 0c 00 (LSB first).
        if tag == 3 && len >= 3 && ext[pos + 1..pos + 4] == [0x03, 0x0c, 0x00] {
            return true;
        }
        pos += 1 + len;
    }
    false
}

/// DW-HDMI register offsets.
mod reg {
    pub const IH_I2CM_STAT0: usize = 0x0105;
    pub const IH_I2CMPHY_STAT0: usize = 0x0108;
    pub const IH_MUTE: usize = 0x01FF;

    pub const TX_INVID0: usize = 0x0200;
    pub const TX_INSTUFFING: usize = 0x0201;
    pub const TX_GYDATA0: usize = 0x0202;
    pub const TX_GYDATA1: usize = 0x0203;
    pub const TX_RCRDATA0: usize = 0x0204;
    pub const TX_RCRDATA1: usize = 0x0205;
    pub const TX_BCBDATA0: usize = 0x0206;
    pub const TX_BCBDATA1: usize = 0x0207;

    pub const VP_PR_CD: usize = 0x0801;
    pub const VP_STUFF: usize = 0x0802;
    pub const VP_REMAP: usize = 0x0803;
    pub const VP_CONF: usize = 0x0804;

    pub const FC_INVIDCONF: usize = 0x1000;
    pub const FC_INHACTV0: usize = 0x1001;
    pub const FC_INHACTV1: usize = 0x1002;
    pub const FC_INHBLANK0: usize = 0x1003;
    pub const FC_INHBLANK1: usize = 0x1004;
    pub const FC_INVACTV0: usize = 0x1005;
    pub const FC_INVACTV1: usize = 0x1006;
    pub const FC_INVBLANK: usize = 0x1007;
    pub const FC_HSYNCINDELAY0: usize = 0x1008;
    pub const FC_HSYNCINDELAY1: usize = 0x1009;
    pub const FC_HSYNCINWIDTH0: usize = 0x100A;
    pub const FC_HSYNCINWIDTH1: usize = 0x100B;
    pub const FC_VSYNCINDELAY: usize = 0x100C;
    pub const FC_VSYNCINWIDTH: usize = 0x100D;
    pub const FC_CTRLDUR: usize = 0x1011;
    pub const FC_EXCTRLDUR: usize = 0x1012;
    pub const FC_EXCTRLSPAC: usize = 0x1013;
    pub const FC_CH0PREAM: usize = 0x1014;
    pub const FC_CH1PREAM: usize = 0x1015;
    pub const FC_CH2PREAM: usize = 0x1016;

    pub const PHY_STAT0: usize = 0x3004;
    pub const PHY_I2CM_ADDRESS: usize = 0x3021;
    pub const PHY_I2CM_DATAO_1: usize = 0x3022;
    pub const PHY_I2CM_DATAO_0: usize = 0x3023;
    pub const PHY_I2CM_OPERATION: usize = 0x3026;

    pub const MC_CLKDIS: usize = 0x4001;
    pub const MC_SWRSTZ: usize = 0x4002;
    pub const MC_FLOWCTRL: usize = 0x4004;

    pub const CSC_CFG: usize = 0x4100;
    pub const CSC_SCALE: usize = 0x4101;
    pub const CSC_COEF_A1_MSB: usize = 0x4102;
    pub const CSC_COEF_A1_LSB: usize = 0x4103;
    pub const CSC_COEF_B1_MSB: usize = 0x410A;
    pub const CSC_COEF_B1_LSB: usize = 0x410B;
    pub const CSC_COEF_C1_MSB: usize = 0x4112;
    pub const CSC_COEF_C1_LSB: usize = 0x4113;

    pub const I2CM_SLAVE: usize = 0x7E00;
    pub const I2CM_ADDRESS: usize = 0x7E01;
    pub const I2CM_DATAI: usize = 0x7E03;
    pub const I2CM_OPERATION: usize = 0x7E04;
    pub const I2CM_INT: usize = 0x7E05;
    pub const I2CM_CTLINT: usize = 0x7E06;
    pub const I2CM_DIV: usize = 0x7E07;
    pub const I2CM_SEGADDR: usize = 0x7E08;
    pub const I2CM_SOFTRSTZ: usize = 0x7E09;
    pub const I2CM_SEGPTR: usize = 0x7E0A;
    pub const I2CM_SS_SCL_HCNT_0: usize = 0x7E0C;
    pub const I2CM_SS_SCL_LCNT_0: usize = 0x7E0E;
}

/// Synopsys DesignWare HDMI controller handle.
pub struct DwHdmi {
    pub base: usize,
    /// Address shift (`0` for 8-bit registers, `2` for 32-bit spaced).
    pub reg_shift: usize,
    /// DDC standard-mode SCL high/low counts (Allwinner: `0xd8` / `0xfe`).
    pub i2c_clk_high: u8,
    pub i2c_clk_low: u8,
}

impl DwHdmi {
    /// Construct a DW-HDMI controller handle for Allwinner SoCs.
    ///
    /// # Safety
    ///
    /// `base` must point to a valid, exclusively managed DW-HDMI MMIO block.
    pub const unsafe fn new_sunxi(base: usize) -> Self {
        Self {
            base,
            reg_shift: 0,
            i2c_clk_high: 0xd8,
            i2c_clk_low: 0xfe,
        }
    }

    #[inline]
    pub(crate) fn read(&self, offset: usize) -> u8 {
        let addr = self.base + (offset << self.reg_shift);
        // SAFETY: Caller provides valid DW-HDMI MMIO base.
        if self.reg_shift == 0 {
            unsafe { read8(addr as *const u8) }
        } else {
            unsafe { read32(addr as *const u32) as u8 }
        }
    }

    #[inline]
    pub(crate) fn write(&self, offset: usize, val: u8) {
        let addr = self.base + (offset << self.reg_shift);
        // SAFETY: Caller provides valid DW-HDMI MMIO base.
        if self.reg_shift == 0 {
            unsafe { write8(addr as *mut u8, val) };
        } else {
            unsafe { write32(addr as *mut u32, u32::from(val)) };
        }
    }

    #[inline]
    pub(crate) fn modify(&self, offset: usize, mask: u8, val: u8) {
        let cur = self.read(offset) & !mask;
        self.write(offset, cur | (val & mask));
    }

    /// Mute top-level interrupts and enable DDC I2C master status bits.
    pub fn init(&self) {
        // Mute wakeup + all interrupts.
        self.write(reg::IH_MUTE, 0x03);
        // Enable I2C master done IRQ and NACK/arbitration error IRQ.
        self.write(reg::I2CM_INT, !0x04);
        self.write(reg::I2CM_CTLINT, !0x44);
    }

    /// Poll `HDMI_PHY_STAT0.HPD` for up to `timeout_ms` milliseconds.
    pub fn detect_hpd(&self, timeout_ms: u32) -> bool {
        let iters = timeout_ms.saturating_mul(10);
        for _ in 0..=iters {
            if self.read(reg::PHY_STAT0) & 0x02 != 0 {
                return true;
            }
            fstart_arch::udelay(100);
        }
        false
    }

    /// Read a 128-byte EDID block over the DW-HDMI DDC I2C master.
    pub fn read_edid_block(&self, block: u8, buf: &mut [u8; 128]) -> bool {
        let shift = (block % 2) * 0x80;

        self.write(reg::I2CM_SS_SCL_HCNT_0, self.i2c_clk_high);
        self.write(reg::I2CM_SS_SCL_LCNT_0, self.i2c_clk_low);
        self.modify(reg::I2CM_DIV, 0x08, 0x00); // Standard 100 kHz mode.

        self.write(reg::I2CM_SLAVE, 0x50);
        self.write(reg::I2CM_SEGADDR, 0x30);
        self.write(reg::I2CM_SEGPTR, block >> 1);

        for _ in 0..5 {
            let mut ok = true;
            for (n, slot) in buf.iter_mut().enumerate() {
                self.write(reg::I2CM_ADDRESS, shift.wrapping_add(n as u8));
                self.write(reg::I2CM_OPERATION, if block == 0 { 0x01 } else { 0x02 });
                if !self.ddc_wait_done(10) {
                    self.modify(reg::I2CM_SOFTRSTZ, 0x01, 0x00);
                    ok = false;
                    break;
                }
                *slot = self.read(reg::I2CM_DATAI);
            }
            if ok {
                return true;
            }
        }
        false
    }

    fn ddc_wait_done(&self, timeout_ms: u32) -> bool {
        for _ in 0..timeout_ms.saturating_mul(10) {
            let stat = self.read(reg::IH_I2CM_STAT0);
            if stat & 0x02 != 0 {
                self.write(reg::IH_I2CM_STAT0, stat);
                return true;
            }
            fstart_arch::udelay(100);
        }
        false
    }

    /// Read EDID blocks 0 (and 1 if present) and return the preferred timing.
    pub fn read_edid_timing(
        &self,
        max_width: u16,
        max_height: u16,
        max_clock_hz: u32,
    ) -> Option<DisplayTiming> {
        let mut block0 = [0u8; 128];
        if !self.read_edid_block(0, &mut block0) {
            return None;
        }
        let mut block1 = [0u8; 128];
        let ext = if block0[0x7e] != 0 && self.read_edid_block(1, &mut block1) {
            Some(&block1)
        } else {
            None
        };
        DisplayTiming::from_edid(&block0, ext, max_width, max_height, max_clock_hz)
    }

    /// Write a 16-bit register on a Synopsys/H6/D1 PHY via DW-HDMI's PHY I2C master.
    pub fn phy_i2c_write(&self, addr: u8, data: u16) {
        self.write(reg::IH_I2CMPHY_STAT0, 0xff);
        self.write(reg::PHY_I2CM_ADDRESS, addr);
        self.write(reg::PHY_I2CM_DATAO_1, (data >> 8) as u8);
        self.write(reg::PHY_I2CM_DATAO_0, data as u8);
        self.write(reg::PHY_I2CM_OPERATION, 0x10); // WRITE
        for _ in 0..10_000 {
            let stat = self.read(reg::IH_I2CMPHY_STAT0);
            if stat & 0x03 != 0 {
                self.write(reg::IH_I2CMPHY_STAT0, stat);
                break;
            }
            fstart_arch::udelay(100);
        }
    }

    /// Program the Frame Composer timing registers (step 1 of video bring-up,
    /// before PHY PLL configuration).
    pub fn configure_av_composer(&self, t: &DisplayTiming) {
        let hbl = t.hback_porch + t.hfront_porch + t.hsync_len;
        let vbl = t.vback_porch + t.vfront_porch + t.vsync_len;

        let mut inv: u8 = 0x10; // DE active high, progressive, HDCP keepout inactive.
        if t.vsync_positive {
            inv |= 0x40;
        }
        if t.hsync_positive {
            inv |= 0x20;
        }
        if t.hdmi_monitor {
            inv |= 0x08;
        }
        self.write(reg::FC_INVIDCONF, inv);

        self.write(reg::FC_INHACTV1, (t.hactive >> 8) as u8);
        self.write(reg::FC_INHACTV0, t.hactive as u8);
        self.write(reg::FC_INVACTV1, (t.vactive >> 8) as u8);
        self.write(reg::FC_INVACTV0, t.vactive as u8);

        self.write(reg::FC_INHBLANK1, (hbl >> 8) as u8);
        self.write(reg::FC_INHBLANK0, hbl as u8);
        self.write(reg::FC_INVBLANK, vbl as u8);

        self.write(reg::FC_HSYNCINDELAY1, (t.hfront_porch >> 8) as u8);
        self.write(reg::FC_HSYNCINDELAY0, t.hfront_porch as u8);
        self.write(reg::FC_VSYNCINDELAY, t.vfront_porch as u8);

        self.write(reg::FC_HSYNCINWIDTH1, (t.hsync_len >> 8) as u8);
        self.write(reg::FC_HSYNCINWIDTH0, t.hsync_len as u8);
        self.write(reg::FC_VSYNCINWIDTH, t.vsync_len as u8);
    }

    /// Enable the RGB888 24-bit video path, packetizer, CSC bypass, video
    /// sampler, and TMDS overflow reset (step 2, after PHY configuration).
    pub fn enable_video_path(&self) {
        // Control period minimum durations and TMDS channel preambles.
        self.write(reg::FC_CTRLDUR, 12);
        self.write(reg::FC_EXCTRLDUR, 32);
        self.write(reg::FC_EXCTRLSPAC, 1);
        self.write(reg::FC_CH0PREAM, 0x0b);
        self.write(reg::FC_CH1PREAM, 0x16);
        self.write(reg::FC_CH2PREAM, 0x21);

        // Bypass CSC (RGB888 in == RGB888 out).
        self.write(reg::MC_FLOWCTRL, 0x00);

        // Enable pixel clock and TMDS clock.
        let mut clkdis: u8 = 0x7f;
        clkdis &= !0x01; // pixelclk
        self.write(reg::MC_CLKDIS, clkdis);
        clkdis &= !0x02; // tmdsclk
        self.write(reg::MC_CLKDIS, clkdis);

        self.write(reg::MC_FLOWCTRL, 0x00);

        // Video packetizer: 24-bit RGB bypass.
        self.write(reg::VP_PR_CD, 0x00);
        self.modify(reg::VP_STUFF, 0x01, 0x01);
        self.modify(reg::VP_CONF, 0x14, 0x04);
        self.modify(reg::VP_STUFF, 0x20, 0x20);
        self.write(reg::VP_REMAP, 0x00);
        self.modify(reg::VP_CONF, 0x68, 0x40);
        self.modify(reg::VP_STUFF, 0x06, 0x06);
        self.modify(reg::VP_CONF, 0x03, 0x03);

        // CSC identity matrix + 24bpp.
        self.write(reg::CSC_CFG, 0x00);
        self.modify(reg::CSC_SCALE, 0xf0, 0x00);
        const IDENTITY: [[u16; 4]; 3] = [[0x2000, 0, 0, 0], [0, 0x2000, 0, 0], [0, 0, 0x2000, 0]];
        for (i, &[a, b, c]) in [
            [IDENTITY[0][0], IDENTITY[1][0], IDENTITY[2][0]],
            [IDENTITY[0][1], IDENTITY[1][1], IDENTITY[2][1]],
            [IDENTITY[0][2], IDENTITY[1][2], IDENTITY[2][2]],
            [IDENTITY[0][3], IDENTITY[1][3], IDENTITY[2][3]],
        ]
        .iter()
        .enumerate()
        {
            self.write(reg::CSC_COEF_A1_LSB + i * 2, a as u8);
            self.write(reg::CSC_COEF_A1_MSB + i * 2, (a >> 8) as u8);
            self.write(reg::CSC_COEF_B1_LSB + i * 2, b as u8);
            self.write(reg::CSC_COEF_B1_MSB + i * 2, (b >> 8) as u8);
            self.write(reg::CSC_COEF_C1_LSB + i * 2, c as u8);
            self.write(reg::CSC_COEF_C1_MSB + i * 2, (c >> 8) as u8);
        }
        self.modify(reg::CSC_SCALE, 0x03, 0x01);

        // Video sampler: RGB888 1x24 (mapping = 0x01), stuff zeros during blanking.
        self.write(reg::TX_INVID0, 0x01);
        self.write(reg::TX_INSTUFFING, 0x07);
        for r in [
            reg::TX_GYDATA0,
            reg::TX_GYDATA1,
            reg::TX_RCRDATA0,
            reg::TX_RCRDATA1,
            reg::TX_BCBDATA0,
            reg::TX_BCBDATA1,
        ] {
            self.write(r, 0x00);
        }

        // Clear TMDS FIFO overflow (Synopsys erratum workaround).
        self.write(reg::MC_SWRSTZ, !0x02);
        let inv = self.read(reg::FC_INVIDCONF);
        for _ in 0..4 {
            self.write(reg::FC_INVIDCONF, inv);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_edid_1080p_with_hdmi_ext() {
        // Real ASUS VS238 1920x1080@60 EDID from U-Boot dw_hdmi.c.
        let mut block0 = [0u8; 128];
        block0[..8].copy_from_slice(&[0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00]);
        // DTD 0 at offset 54: 1920x1080 @ 148.5 MHz (0x3a02 = 14850 * 10 kHz).
        block0[54..72].copy_from_slice(&[
            0x02, 0x3a, 0x80, 0x18, 0x71, 0x38, 0x2d, 0x40, 0x58, 0x2c, 0x45, 0x00, 0xfd, 0x1e,
            0x11, 0x00, 0x00, 0x1e,
        ]);
        block0[126] = 1;
        let sum = block0[..127].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        block0[127] = 0u8.wrapping_sub(sum);

        let mut ext = [0u8; 128];
        ext[0] = 0x02;
        ext[1] = 0x03;
        ext[2] = 10; // DTD offset
        // Vendor-Specific Data Block (tag=3, len=5): HDMI OUI 03 0c 00
        ext[4..10].copy_from_slice(&[(3 << 5) | 5, 0x03, 0x0c, 0x00, 0x10, 0x00]);
        let ext_sum = ext[..127].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        ext[127] = 0u8.wrapping_sub(ext_sum);

        let t = DisplayTiming::from_edid(&block0, Some(&ext), 1920, 1200, 148_500_000).unwrap();
        assert_eq!(t.hactive, 1920);
        assert_eq!(t.vactive, 1080);
        assert_eq!(t.pixel_clock_hz, 148_500_000);
        assert_eq!((t.hfront_porch, t.hsync_len, t.hback_porch), (88, 44, 148));
        assert_eq!((t.vfront_porch, t.vsync_len, t.vback_porch), (4, 5, 36));
        assert!(t.hsync_positive && t.vsync_positive && t.hdmi_monitor);

        // Without extension block -> DVI mode.
        let dvi = DisplayTiming::from_edid(&block0, None, 1920, 1200, 148_500_000).unwrap();
        assert!(!dvi.hdmi_monitor);
    }
}
