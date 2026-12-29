use crate::gma::error::GmaError;
use crate::gma::framebuffer::SurfaceConfig;
use crate::gma::mode::Mode;
use crate::gma::regs::{PIPE_RANGE, PIPECONF};
use crate::gma::types::{Pipe, Port};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PipeConfig {
    pub pipe: Pipe,
    pub mode: Mode,
}

impl PipeConfig {
    pub const fn new(pipe: Pipe, mode: Mode) -> Self {
        Self { pipe, mode }
    }

    /// Encode an Intel display range register, matching libgfxinit's
    /// `Encode(LSW, MSW)` helper and the PRM's `value - 1` convention.
    pub const fn encode_range(low: u16, high: u16) -> u32 {
        PIPE_RANGE::HIGH_MINUS_ONE.val((high as u32) - 1).value
            | PIPE_RANGE::LOW_MINUS_ONE.val((low as u32) - 1).value
    }

    pub const fn htotal(self) -> u32 {
        Self::encode_range(self.mode.hdisplay, self.mode.htotal)
    }

    /// Encoded horizontal blank register value.
    ///
    /// The blanking interval runs from the end of the active region to the end
    /// of the line, so this equals the total register -- the same relation
    /// libgfxinit's `H_Blank_End == H_Total` encodes.
    pub const fn hblank(self) -> u32 {
        Self::encode_range(self.mode.hdisplay, self.mode.htotal)
    }

    pub const fn hsync(self) -> u32 {
        Self::encode_range(self.mode.hsync_start, self.mode.hsync_end)
    }

    pub const fn vtotal(self) -> u32 {
        Self::encode_range(self.mode.vdisplay, self.mode.vtotal)
    }

    /// Encoded vertical blank register value.
    ///
    /// As with `hblank`, the blanking interval ends with the frame.
    pub const fn vblank(self) -> u32 {
        Self::encode_range(self.mode.vdisplay, self.mode.vtotal)
    }

    /// Encoded vertical sync register value.
    ///
    /// Gen3/Gen4 have no VSYNC register (0x6001c is the pipe source size);
    /// generations with one use this to program the sync window.
    pub const fn vsync(self) -> u32 {
        Self::encode_range(self.mode.vsync_start, self.mode.vsync_end)
    }

    /// Encode the framebuffer source size independently of native scanout
    /// timings. A panel fitter consumes this size, not the destination mode.
    pub fn surface_source(surface: SurfaceConfig) -> Result<u32, GmaError> {
        let width = u16::try_from(surface.width).map_err(|_| GmaError::InvalidConfig)?;
        let height = u16::try_from(surface.height).map_err(|_| GmaError::InvalidConfig)?;
        if width == 0 || height == 0 {
            return Err(GmaError::InvalidConfig);
        }
        Ok(Self::encode_range(height, width))
    }
}

/// Legacy/GMCH `PIPECONF.BPC` selector for a port.
///
/// The legacy paths implement 18bpp (6 bpc) LVDS, so dithering is enabled to
/// hide banding against the 8 bpc framebuffer, matching libgfxinit's
/// `BPC_Conf` (dither when `Framebuffer.BPC /= Mode.BPC`). VGA, HDMI and DP
/// run at 8 bpc with no dither.
pub(crate) const fn pipeconf_bpc_bits(port: Port) -> u32 {
    match port {
        Port::Lvds => PIPECONF::BPC::Bits6.value | PIPECONF::DITHER::SET.value,
        _ => PIPECONF::BPC::Bits8.value,
    }
}
