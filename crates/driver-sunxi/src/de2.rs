//! Allwinner DE2 Display Engine mixer driver.
//!
//! Configures a single linear XRGB8888 UI framebuffer plane feeding a TCON
//! pipeline. Reusable across H3, H5, A64, and D1 (DE2 at `0x0500_0000`).
//!
//! Reference: U-Boot `drivers/video/sunxi/sunxi_de2.c`.

use fstart_core::mmio::{MmioReadWrite, write32};
use tock_registers::interfaces::{Readable, Writeable};
use tock_registers::register_structs;

register_structs! {
    /// DE2 internal clock/bus/reset register block (`de2_base + 0x0000`).
    DeClkRegs {
        /// Module clock gate (offset 0x00, 32-bit).
        (0x00 => gate_cfg: MmioReadWrite<u32>),
        /// Bus clock gate (offset 0x04, 32-bit).
        (0x04 => bus_cfg: MmioReadWrite<u32>),
        /// Soft reset (offset 0x08, 32-bit).
        (0x08 => rst_cfg: MmioReadWrite<u32>),
        /// Clock divider (offset 0x0c, 32-bit).
        (0x0c => div_cfg: MmioReadWrite<u32>),
        /// Mixer-to-TCON output select (offset 0x10, 32-bit).
        (0x10 => sel_cfg: MmioReadWrite<u32>),
        (0x14 => @END),
    }
}

register_structs! {
    /// DE2 mixer global control block (`mux_base + 0x00000`).
    DeGlbRegs {
        /// Global control (bit 0 = enable) (offset 0x00, 32-bit).
        (0x00 => ctl: MmioReadWrite<u32>),
        /// Status (offset 0x04, 32-bit).
        (0x04 => status: MmioReadWrite<u32>),
        /// Double-buffer commit (write 1 to latch) (offset 0x08, 32-bit).
        (0x08 => dbuff: MmioReadWrite<u32>),
        /// Mixer output size `(h-1) << 16 | (w-1)` (offset 0x0c, 32-bit).
        (0x0c => size: MmioReadWrite<u32>),
        (0x10 => @END),
    }
}

register_structs! {
    /// DE2 alpha blender block (`mux_base + 0x01000`).
    DeBldRegs {
        /// Fill color & pipe enable (offset 0x00, 32-bit).
        (0x00 => fcolor_ctl: MmioReadWrite<u32>),
        /// Pipe 0 fill color (offset 0x04, 32-bit).
        (0x04 => pipe0_fcolor: MmioReadWrite<u32>),
        /// Pipe 0 input size (offset 0x08, 32-bit).
        (0x08 => pipe0_insize: MmioReadWrite<u32>),
        /// Pipe 0 offset (offset 0x0c, 32-bit).
        (0x0c => pipe0_offset: MmioReadWrite<u32>),
        (0x10 => _res0: [u8; 0x70]),
        /// Channel-to-pipe routing (offset 0x80, 32-bit).
        (0x80 => route: MmioReadWrite<u32>),
        /// Premultiply control (offset 0x84, 32-bit).
        (0x84 => premultiply: MmioReadWrite<u32>),
        /// Background color (offset 0x88, 32-bit).
        (0x88 => bkcolor: MmioReadWrite<u32>),
        /// Output size (offset 0x8c, 32-bit).
        (0x8c => output_size: MmioReadWrite<u32>),
        /// Blend mode 0 (offset 0x90, 32-bit).
        (0x90 => bld_mode0: MmioReadWrite<u32>),
        (0x94 => _res1: [u8; 0x1c]),
        /// Color key control (offset 0xb0, 32-bit).
        (0xb0 => ck_ctl: MmioReadWrite<u32>),
        (0xb4 => _res2: [u8; 0x48]),
        /// Output control (bit 1 = interlace) (offset 0xfc, 32-bit).
        (0xfc => out_ctl: MmioReadWrite<u32>),
        (0x100 => @END),
    }
}

register_structs! {
    /// DE2 UI overlay channel register block (`mux_base + 0x02000 + chan * 0x1000`).
    DeUiRegs {
        /// Overlay 0 attribute (bit 0 = en, bits [11:8] = format) (offset 0x00, 32-bit).
        (0x00 => attr: MmioReadWrite<u32>),
        /// Overlay 0 memory size (offset 0x04, 32-bit).
        (0x04 => size: MmioReadWrite<u32>),
        /// Overlay 0 coordinates (offset 0x08, 32-bit).
        (0x08 => coord: MmioReadWrite<u32>),
        /// Overlay 0 line pitch in bytes (offset 0x0c, 32-bit).
        (0x0c => pitch: MmioReadWrite<u32>),
        /// Overlay 0 top field low address (offset 0x10, 32-bit).
        (0x10 => top_laddr: MmioReadWrite<u32>),
        /// Overlay 0 bottom field low address (offset 0x14, 32-bit).
        (0x14 => bot_laddr: MmioReadWrite<u32>),
        /// Overlay 0 fill color (offset 0x18, 32-bit).
        (0x18 => fcolor: MmioReadWrite<u32>),
        (0x1c => _res0: [u8; 0x64]),
        /// High address bits for overlays 0..3 (offset 0x80, 32-bit).
        (0x80 => top_haddr: MmioReadWrite<u32>),
        /// Bottom high address bits (offset 0x84, 32-bit).
        (0x84 => bot_haddr: MmioReadWrite<u32>),
        /// Overall UI layer size (offset 0x88, 32-bit).
        (0x88 => ovl_size: MmioReadWrite<u32>),
        (0x8c => @END),
    }
}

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

/// Allwinner DE2 mixer handle.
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

    /// Configure the mixer for a single linear 32-bpp XRGB8888 framebuffer.
    pub fn set_mode_xrgb8888(&self, width: u16, height: u16, fb_addr: u64) {
        let mux_base = self.base + if self.mux == 0 { 0x10_0000 } else { 0x20_0000 };
        let size = ((u32::from(height) - 1) << 16) | (u32::from(width) - 1);

        // SAFETY: Caller supplies valid DE2 MMIO base with DE clock ungated.
        let clk = unsafe { &*(self.base as *const DeClkRegs) };
        let glb = unsafe { &*(mux_base as *const DeGlbRegs) };
        let bld = unsafe { &*((mux_base + 0x1000) as *const DeBldRegs) };
        let ui1 = unsafe { &*((mux_base + 0x3000) as *const DeUiRegs) };

        let rst_bit = if self.h3_reset_quirk && self.mux != 0 {
            4
        } else {
            1u32 << self.mux
        };
        let mux_bit = 1u32 << self.mux;
        clk.rst_cfg.set(clk.rst_cfg.get() | rst_bit);
        clk.gate_cfg.set(clk.gate_cfg.get() | mux_bit);
        clk.bus_cfg.set(clk.bus_cfg.get() | mux_bit);
        clk.sel_cfg.set(clk.sel_cfg.get() & !1);

        glb.ctl.set(1);
        glb.status.set(0);
        glb.dbuff.set(1);
        glb.size.set(size);

        // Zero channels 0..4 and the blender block before configuring channel 1.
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
        bld.fcolor_ctl.set(0x0000_0101);
        bld.route.set(1);
        bld.premultiply.set(0);
        bld.bkcolor.set(0xff00_0000);
        bld.bld_mode0.set(0x0301_0301);
        bld.output_size.set(size);
        bld.out_ctl.set(0);
        bld.ck_ctl.set(0);
        bld.pipe0_fcolor.set(0xff00_0000);
        bld.pipe0_insize.set(size);

        // Disable scalers, contrast/color enhancers, and CSC.
        for &off in &DE2_DISABLE_UNIT_OFFSETS {
            // SAFETY: Valid DE2 sub-unit control register at offset 0.
            unsafe { write32((mux_base + off) as *mut u32, 0) };
        }

        // Configure UI channel 1 overlay 0 as XRGB8888 linear framebuffer.
        ui1.attr.set(1 | (DE2_FORMAT_XRGB_8888 << 8));
        ui1.size.set(size);
        ui1.coord.set(0);
        ui1.pitch.set(u32::from(width) * 4);
        ui1.top_laddr.set(fb_addr as u32);
        ui1.top_haddr.set(((fb_addr >> 32) & 0xff) as u32);
        ui1.ovl_size.set(size);

        // Commit double-buffered registers.
        glb.dbuff.set(1);
    }
}
