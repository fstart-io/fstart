//! Allwinner HDMI display pipeline bring-up (DE2 → TCON → DW-HDMI → HDMI PHY).
//!
//! Brings up a linear XRGB8888 framebuffer for UEFI GOP (`FramebufferInfo`).
//! The individual IP blocks ([`crate::de2`], [`crate::tcon`], [`crate::dw_hdmi`],
//! [`crate::hdmi_phy`]) are shared across Allwinner sunxi SoCs; this module
//! provides SoC-specific clock & pipeline wiring.

use fstart_core::services::FramebufferInfo;
use tock_registers::interfaces::{Readable, Writeable};

use crate::ccu_regs::SunxiH3CcuRegs;
use crate::de2::SunxiDe2;
use crate::dw_hdmi::{DisplayTiming, DwHdmi};
use crate::h3_ccu::H3_CCU_BASE;
use crate::hdmi_phy::SunxiH3HdmiPhy;
use crate::tcon::SunxiTcon;

/// H3/H5 display IP base addresses.
const H3_DE2_BASE: usize = 0x0100_0000;
const H3_LCD0_BASE: usize = 0x01c0_c000;
const H3_HDMI_BASE: usize = 0x01ee_0000;
const H3_HDMI_PHY_BASE: usize = H3_HDMI_BASE + 0x10000;

/// H3/H5 CCU bit positions in `bus_gate1` / `bus_reset1`.
const AHB_LCD0_BIT: u32 = 1 << 3;
const AHB_HDMI_PHY_RST_BIT: u32 = 1 << 10;
const AHB_HDMI_BIT: u32 = 1 << 11;
const AHB_DE_BIT: u32 = 1 << 12;

/// Compute `(n, m, phy_div)` for Allwinner `PLL_VIDEO` (24 MHz * n / m / div)
/// to match `clk_khz` as closely as possible without exceeding it.
fn solve_pll3(clk_khz: u32) -> (u32, u32, u32) {
    let mut best_n = 99u32;
    let mut best_m = 8u32;
    let mut best_div = 4u32;
    let mut best_diff = u32::MAX;

    for div in 1..=16u32 {
        let target = clk_khz.saturating_mul(div);
        if !(192_000..=912_000).contains(&target) {
            continue;
        }
        for m in 1..=16u32 {
            let n = (m * target) / 24_000;
            if (1..=128).contains(&n) {
                let actual = (24_000 * n) / m / div;
                let diff = clk_khz.saturating_sub(actual);
                if diff < best_diff {
                    best_diff = diff;
                    best_n = n;
                    best_m = m;
                    best_div = div;
                    if diff == 0 {
                        return (best_n, best_m, best_div);
                    }
                }
            }
        }
    }
    (best_n, best_m, best_div)
}

const PLL_LOCK_TIMEOUT_US: u32 = 10_000;

fn set_h3_pll3_factors(ccu: &SunxiH3CcuRegs, m: u32, n: u32) -> Option<u32> {
    let val = (1 << 31) | (1 << 24) | (((n - 1) & 0x7f) << 8) | ((m - 1) & 0x0f);
    ccu.pll3_cfg.set(val);
    for _ in 0..PLL_LOCK_TIMEOUT_US {
        if ccu.pll3_cfg.get() & (1 << 28) != 0 {
            return Some(24_000_000u32.saturating_mul(n) / m);
        }
        fstart_arch::udelay(1);
    }
    None
}

fn set_h3_pll10(ccu: &SunxiH3CcuRegs, freq_hz: u32) -> bool {
    let m = 2u32;
    let n = (freq_hz / (24_000_000 / m)).clamp(1, 128);
    let val = (1 << 31) | (1 << 24) | (((n - 1) & 0x7f) << 8) | ((m - 1) & 0x0f);
    ccu.pll10_cfg.set(val);
    for _ in 0..PLL_LOCK_TIMEOUT_US {
        if ccu.pll10_cfg.get() & (1 << 28) != 0 {
            return true;
        }
        fstart_arch::udelay(1);
    }
    false
}

/// Initialize the H3/H5 HDMI display pipeline (DE2 mixer0 → LCD0/TCON1 →
/// DW-HDMI → H3/H5 HDMI PHY) with a linear 32-bpp XRGB8888 framebuffer at
/// `fb_addr` (bounded by `fb_max_bytes`).
///
/// Returns `None` if no display is detected on HPD or if a display PLL fails
/// to lock. If a display is attached but EDID cannot be read or parsed, falls
/// back to 1280×720@60 Hz DVI.
///
/// # Safety
///
/// `fb_addr..fb_addr + fb_max_bytes` must be a valid, CPU-writable, reserved
/// DRAM range that matches the physical address programmed into DE2, and the
/// H3/H5 CCU/HDMI/DE2/LCD0 MMIO blocks must be mapped and exclusively managed.
pub unsafe fn init_h3_hdmi(fb_addr: u64, fb_max_bytes: usize) -> Option<FramebufferInfo> {
    // SAFETY: Fixed H3/H5 CCU MMIO block.
    let ccu = unsafe { &*(H3_CCU_BASE as *const SunxiH3CcuRegs) };

    // 1. Bring up initial PLL3 (297 MHz) and HDMI clocks/resets for HPD + EDID.
    if set_h3_pll3_factors(ccu, 8, 99).is_none() {
        fstart_log::warn!("HDMI: initial PLL3 lock timed out");
        return None;
    }
    // HDMI parent = PLL3 (bits [25:24] = 0), gate = bit 31.
    ccu.hdmi_clk_cfg
        .set((ccu.hdmi_clk_cfg.get() & !(3 << 24)) | (1 << 31));
    // HDMI DDC / slow clock gate = bit 31.
    ccu.hdmi_slow_clk_cfg
        .set(ccu.hdmi_slow_clk_cfg.get() | (1 << 31));
    // Deassert HDMI PHY (bit 10) and HDMI ctrl (bit 11) resets, ungate AHB HDMI.
    ccu.bus_reset1
        .set(ccu.bus_reset1.get() | AHB_HDMI_PHY_RST_BIT | AHB_HDMI_BIT);
    ccu.bus_gate1.set(ccu.bus_gate1.get() | AHB_HDMI_BIT);

    // SAFETY: Fixed H3/H5 HDMI controller and PHY MMIO bases.
    let hdmi = unsafe { DwHdmi::new_sunxi(H3_HDMI_BASE) };
    let phy = unsafe { SunxiH3HdmiPhy::new(H3_HDMI_PHY_BASE) };

    phy.init();
    if !hdmi.detect_hpd(300) {
        fstart_log::info!("HDMI: no display detected (HPD low)");
        return None;
    }
    hdmi.init();

    // 2. Read EDID preferred timing (capped at 1920x1200 @ 148.5 MHz so 32bpp
    //    always fits in our reserved framebuffer window).
    let timing = match hdmi.read_edid_timing(1920, 1200, 148_500_000) {
        Some(t) if usize::from(t.hactive) * usize::from(t.vactive) * 4 <= fb_max_bytes => {
            fstart_log::info!(
                "HDMI: EDID {}x{} @ {} kHz ({})",
                t.hactive,
                t.vactive,
                t.pixel_clock_hz / 1000,
                if t.hdmi_monitor { "HDMI" } else { "DVI" },
            );
            t
        }
        _ => {
            fstart_log::info!("HDMI: EDID unavailable, falling back to 1280x720@60");
            DisplayTiming::CEA_720P60
        }
    };

    let fb_bytes = usize::from(timing.hactive) * usize::from(timing.vactive) * 4;
    if fb_bytes > fb_max_bytes {
        fstart_log::warn!("HDMI: mode requires {} bytes, exceeds window", fb_bytes);
        return None;
    }

    // Clear framebuffer to black before enabling scanout.
    // SAFETY: Caller reserves `fb_addr..fb_addr+fb_max_bytes` in DRAM.
    unsafe {
        core::ptr::write_bytes(fb_addr as *mut u8, 0, fb_bytes);
    }

    // 3. Configure DE2 clocks (PLL10 = 432 MHz, DE parent = PLL10) & mixer0.
    if !set_h3_pll10(ccu, 432_000_000) {
        fstart_log::warn!("HDMI: PLL10 lock timed out");
        return None;
    }
    ccu.de_clk_cfg
        .set((ccu.de_clk_cfg.get() & !(3 << 24)) | (1 << 24) | (1 << 31));
    ccu.bus_reset1.set(ccu.bus_reset1.get() | AHB_DE_BIT);
    ccu.bus_gate1.set(ccu.bus_gate1.get() | AHB_DE_BIT);

    // SAFETY: Fixed H3/H5 DE2 MMIO base with DE bus clock ungated above.
    let de2 = unsafe { SunxiDe2::new(H3_DE2_BASE, 0, true) };
    de2.set_mode_xrgb8888(timing.hactive, timing.vactive, fb_addr);

    // 4. Configure DW-HDMI Frame Composer, exact PLL3 + PHY, and video path.
    hdmi.configure_av_composer(&timing);
    let (n, m, phy_div) = solve_pll3(timing.pixel_clock_hz / 1000);
    let Some(pll3_hz) = set_h3_pll3_factors(ccu, m, n) else {
        fstart_log::warn!("HDMI: pixel-clock PLL3 lock timed out");
        return None;
    };
    phy.configure(timing.pixel_clock_hz, phy_div);
    hdmi.enable_video_path();

    // 5. Configure LCD0 (TCON1 channel) clocks and timing generator.
    let tcon_div = pll3_hz.div_ceil(timing.pixel_clock_hz).clamp(1, 16);
    ccu.bus_reset1.set(ccu.bus_reset1.get() | AHB_LCD0_BIT);
    ccu.bus_gate1.set(ccu.bus_gate1.get() | AHB_LCD0_BIT);
    ccu.lcd0_clk_cfg.set((1 << 31) | ((tcon_div - 1) & 0x0f));

    let tcon = SunxiTcon::new(H3_LCD0_BASE);
    tcon.init();
    tcon.set_tcon1_mode(&timing);
    tcon.enable();

    // 6. Enable PHY TMDS outputs and re-scramble DW-HDMI offsets for Linux.
    phy.enable(&hdmi, &timing);

    Some(FramebufferInfo {
        base_addr: fb_addr,
        width: u32::from(timing.hactive),
        height: u32::from(timing.vactive),
        stride: u32::from(timing.hactive),
        bits_per_pixel: 32,
        red_pos: 16,
        red_size: 8,
        green_pos: 8,
        green_size: 8,
        blue_pos: 0,
        blue_size: 8,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pll3_exact_standard_modes() {
        let (n, m, div) = solve_pll3(74_250);
        assert_eq!((24_000 * n) / m / div, 74_250);

        let (n, m, div) = solve_pll3(148_500);
        assert_eq!((24_000 * n) / m / div, 148_500);
    }
}
