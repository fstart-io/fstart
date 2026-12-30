//! Allwinner DE2 Display Engine mixer driver (U-Boot `sunxi_de2.c`).

use fstart_core::mmio::{MmioBus, write32};
use tock_registers::{Read, Write, register_map};

register_map! {
    #![bus(MmioBus)]
    /// DE2 internal clock/bus/reset register block (`de2_base + 0x0000`).
    de_clk_regs {
        /// Module clock gate (offset 0x00, 32-bit).
        0x00 => gate_cfg: u32 { Read, Write },
        /// Bus clock gate (offset 0x04, 32-bit).
        0x04 => bus_cfg: u32 { Read, Write },
        /// Soft reset (offset 0x08, 32-bit).
        0x08 => rst_cfg: u32 { Read, Write },
        /// Clock divider (offset 0x0c, 32-bit).
        0x0c => div_cfg: u32 { Read, Write },
        /// Mixer-to-TCON output select (offset 0x10, 32-bit).
        0x10 => sel_cfg: u32 { Read, Write },
    },
    /// DE2 mixer global control block (`mux_base + 0x00000`).
    de_glb_regs {
        /// Global control (bit 0 = enable) (offset 0x00, 32-bit).
        0x00 => ctl: u32 { Read, Write },
        /// Status (offset 0x04, 32-bit).
        0x04 => status: u32 { Read, Write },
        /// Double-buffer commit (write 1 to latch) (offset 0x08, 32-bit).
        0x08 => dbuff: u32 { Read, Write },
        /// Mixer output size `(h-1) << 16 | (w-1)` (offset 0x0c, 32-bit).
        0x0c => size: u32 { Read, Write },
    },
    /// DE2 alpha blender block (`mux_base + 0x01000`).
    de_bld_regs {
        /// Fill color & pipe enable (offset 0x00, 32-bit).
        0x00 => fcolor_ctl: u32 { Read, Write },
        /// Pipe 0 fill color (offset 0x04, 32-bit).
        0x04 => pipe0_fcolor: u32 { Read, Write },
        /// Pipe 0 input size (offset 0x08, 32-bit).
        0x08 => pipe0_insize: u32 { Read, Write },
        /// Pipe 0 offset (offset 0x0c, 32-bit).
        0x0c => pipe0_offset: u32 { Read, Write },
        0x10 => _,
        /// Channel-to-pipe routing (offset 0x80, 32-bit).
        0x80 => route: u32 { Read, Write },
        /// Premultiply control (offset 0x84, 32-bit).
        0x84 => premultiply: u32 { Read, Write },
        /// Background color (offset 0x88, 32-bit).
        0x88 => bkcolor: u32 { Read, Write },
        /// Output size (offset 0x8c, 32-bit).
        0x8c => output_size: u32 { Read, Write },
        /// Blend mode 0 (offset 0x90, 32-bit).
        0x90 => bld_mode0: u32 { Read, Write },
        0x94 => _,
        /// Color key control (offset 0xb0, 32-bit).
        0xb0 => ck_ctl: u32 { Read, Write },
        0xb4 => _,
        /// Output control (bit 1 = interlace) (offset 0xfc, 32-bit).
        0xfc => out_ctl: u32 { Read, Write },
    },
    /// DE2 UI overlay channel register block (`mux_base + 0x02000 + chan * 0x1000`).
    de_ui_regs {
        /// Overlay 0 attribute (bit 0 = en, bits [11:8] = format) (offset 0x00, 32-bit).
        0x00 => attr: u32 { Read, Write },
        /// Overlay 0 memory size (offset 0x04, 32-bit).
        0x04 => size: u32 { Read, Write },
        /// Overlay 0 coordinates (offset 0x08, 32-bit).
        0x08 => coord: u32 { Read, Write },
        /// Overlay 0 line pitch in bytes (offset 0x0c, 32-bit).
        0x0c => pitch: u32 { Read, Write },
        /// Overlay 0 top field low address (offset 0x10, 32-bit).
        0x10 => top_laddr: u32 { Read, Write },
        /// Overlay 0 bottom field low address (offset 0x14, 32-bit).
        0x14 => bot_laddr: u32 { Read, Write },
        /// Overlay 0 fill color (offset 0x18, 32-bit).
        0x18 => fcolor: u32 { Read, Write },
        0x1c => _,
        /// High address bits for overlays 0..3 (offset 0x80, 32-bit).
        0x80 => top_haddr: u32 { Read, Write },
        /// Bottom high address bits (offset 0x84, 32-bit).
        0x84 => bot_haddr: u32 { Read, Write },
        /// Overall UI layer size (offset 0x88, 32-bit).
        0x88 => ovl_size: u32 { Read, Write },
    },
}
use de_bld_regs::Interface as _;
use de_clk_regs::Interface as _;
use de_glb_regs::Interface as _;
use de_ui_regs::Interface as _;

/// DE2 XRGB8888 pixel format code (bytes `[B, G, R, X]` in little-endian RAM).
const DE2_FORMAT_XRGB_8888: u32 = 4;

/// Offsets of DE2 post-processing units to disable for clean linear RGB scanout.
const DE2_DISABLE_UNIT_OFFSETS: [usize; 11] = [
    0x20000, // VSU
    0x30000, // GSU1
    0x40000, // GSU2
    0x50000, // GSU3
    0xa0000, // FCE
    0xa2000, // BWS
    0xa4000, // LTI
    0xa6000, // PEAK
    0xa8000, // ASE
    0xaa000, // FCC
    0xb0000, // DCSC
];

pub struct SunxiDe2 {
    /// Base address of the DE2 register space (`0x0100_0000` on H3/H5, `0x0500_0000` on D1).
    base: usize,
    /// Mixer index (`0` for H3/H5 HDMI, `0` or `1` on D1).
    mux: u8,
    /// H3/H5 uses bit 2 (value 4) for mux 1 reset instead of bit 1.
    h3_reset_quirk: bool,
}

impl SunxiDe2 {
    /// Construct a DE2 mixer handle from its MMIO base address.
    ///
    /// # Safety
    ///
    /// `base` must point to a valid, exclusively managed DE2 MMIO register
    /// block with the DE bus clock ungated before calling methods on it.
    pub const unsafe fn new(base: usize, mux: u8, h3_reset_quirk: bool) -> Self {
        Self {
            base,
            mux,
            h3_reset_quirk,
        }
    }

    pub fn set_mode_xrgb8888(&self, width: u16, height: u16, fb_addr: u64) {
        let mux_base = self.base + if self.mux == 0 { 0x10_0000 } else { 0x20_0000 };
        let size = ((u32::from(height) - 1) << 16) | (u32::from(width) - 1);

        // SAFETY: Caller supplies valid DE2 MMIO base with DE clock ungated.
        let clk = unsafe { de_clk_regs::Real::new(MmioBus::from_addr(self.base)) };
        let glb = unsafe { de_glb_regs::Real::new(MmioBus::from_addr(mux_base)) };
        let bld = unsafe { de_bld_regs::Real::new(MmioBus::from_addr(mux_base + 0x1000)) };
        let ui1 = unsafe { de_ui_regs::Real::new(MmioBus::from_addr(mux_base + 0x3000)) };

        let rst_bit = if self.h3_reset_quirk && self.mux != 0 {
            4
        } else {
            1u32 << self.mux
        };
        let mux_bit = 1u32 << self.mux;
        clk.rst_cfg().set(clk.rst_cfg().get() | rst_bit);
        clk.gate_cfg().set(clk.gate_cfg().get() | mux_bit);
        clk.bus_cfg().set(clk.bus_cfg().get() | mux_bit);
        clk.sel_cfg().set(clk.sel_cfg().get() & !1);

        glb.ctl().set(1);
        glb.status().set(0);
        glb.dbuff().set(1);
        glb.size().set(size);

        for ch in 0..4usize {
            let ch_base = mux_base + 0x2000 + ch * 0x1000;
            let words = if ch == 0 { 0xe0 / 4 } else { 0x8c / 4 };
            for w in 0..words {
                // SAFETY: Valid DE2 channel register range.
                unsafe { write32((ch_base + w * 4) as *mut u32, 0) };
            }
        }
        for w in 0..(0x100 / 4) {
            // SAFETY: Valid DE2 blender register range.
            unsafe { write32((mux_base + 0x1000 + w * 4) as *mut u32, 0) };
        }

        // Route UI channel 1 to blender pipe 0.
        bld.fcolor_ctl().set(0x0000_0101);
        bld.route().set(1);
        bld.premultiply().set(0);
        bld.bkcolor().set(0xff00_0000);
        bld.bld_mode0().set(0x0301_0301);
        bld.output_size().set(size);
        bld.out_ctl().set(0);
        bld.ck_ctl().set(0);
        bld.pipe0_fcolor().set(0xff00_0000);
        bld.pipe0_insize().set(size);

        for &off in &DE2_DISABLE_UNIT_OFFSETS {
            // SAFETY: Valid DE2 sub-unit control register at offset 0.
            unsafe { write32((mux_base + off) as *mut u32, 0) };
        }

        ui1.attr().set(1 | (DE2_FORMAT_XRGB_8888 << 8));
        ui1.size().set(size);
        ui1.coord().set(0);
        ui1.pitch().set(u32::from(width) * 4);
        ui1.top_laddr().set(fb_addr as u32);
        ui1.top_haddr().set(((fb_addr >> 32) & 0xff) as u32);
        ui1.ovl_size().set(size);

        glb.dbuff().set(1);
    }
}
