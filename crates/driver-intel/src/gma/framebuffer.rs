use fstart_core::services::FramebufferInfo;

use crate::gma::error::GmaError;
use crate::gma::gtt::GTT_PAGE_SIZE;
use crate::gma::scaler::ScalingPolicy;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    /// XRGB8888 in little-endian memory, byte order B, G, R, X.
    Xrgb8888,
}

impl PixelFormat {
    pub const fn bits_per_pixel(self) -> u8 {
        match self {
            Self::Xrgb8888 => 32,
        }
    }

    pub const fn bytes_per_pixel(self) -> u32 {
        (self.bits_per_pixel() as u32) / 8
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TilingMode {
    #[default]
    Linear,
    X,
    Y,
}

impl TilingMode {
    /// Tile width in 4-byte units, matching libgfxinit's `Tile_Width`.
    ///
    /// libgfxinit: `(Linear => 16, X_Tiled => 128, Y_Tiled => 32)`, so a linear
    /// stride must be 64-byte aligned and an X-tiled stride 512-byte aligned.
    pub const fn tile_width_units(self) -> u32 {
        match self {
            Self::Linear => 16,
            Self::X => 128,
            Self::Y => 32,
        }
    }

    pub const fn tile_rows(self) -> u32 {
        match self {
            Self::Linear => 1,
            Self::X => 8,
            Self::Y => 32,
        }
    }

    pub const fn needs_fence(self) -> bool {
        !matches!(self, Self::Linear)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Rotation {
    #[default]
    None,
    Rotate90,
    Rotate180,
    Rotate270,
}

impl Rotation {
    pub const fn is_90_or_270(self) -> bool {
        matches!(self, Self::Rotate90 | Self::Rotate270)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceConfig {
    /// CPU-visible framebuffer physical address, normally GMADR aperture base.
    pub base_addr: u64,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub v_stride: u32,
    pub start_x: u32,
    pub start_y: u32,
    pub offset: u32,
    pub tiling: TilingMode,
    pub rotation: Rotation,
    pub pixel_format: PixelFormat,
}

impl SurfaceConfig {
    pub fn packed(base_addr: u64, width: u32, height: u32, pixel_format: PixelFormat) -> Self {
        Self {
            base_addr,
            width,
            height,
            stride: width,
            v_stride: height,
            start_x: 0,
            start_y: 0,
            offset: 0,
            tiling: TilingMode::Linear,
            rotation: Rotation::None,
            pixel_format,
        }
    }

    pub fn required_bytes(&self) -> Result<u32, GmaError> {
        self.stride
            .checked_mul(self.v_stride)
            .and_then(|pixels| pixels.checked_mul(self.pixel_format.bytes_per_pixel()))
            .ok_or(GmaError::GttSetupFailed)
    }

    pub fn validate_fits(&self, region_size: u32) -> Result<(), GmaError> {
        if self.width == 0
            || self.height == 0
            || self.stride < self.width.saturating_add(self.start_x)
            || self.v_stride < self.height.saturating_add(self.start_y)
            || self.stride_bytes()? % (self.tiling.tile_width_units() * 4) != 0
            || !self.v_stride.is_multiple_of(self.tiling.tile_rows())
        {
            return Err(GmaError::ModeUnavailable);
        }
        if self.rotation.is_90_or_270()
            && (self.offset < crate::gma::gtt::GTT_ROTATION_OFFSET_BYTES
                || self.first_page()? % 64 != 0)
        {
            return Err(GmaError::ModeUnavailable);
        }
        // libgfxinit `Validate_FB` bounds the last framebuffer page, which
        // includes the aperture offset.
        let end = u64::from(self.offset) + u64::from(self.required_bytes()?);
        if end > u64::from(region_size) {
            return Err(GmaError::GttSetupFailed);
        }
        Ok(())
    }

    pub fn stride_bytes(&self) -> Result<u32, GmaError> {
        self.stride
            .checked_mul(self.pixel_format.bytes_per_pixel())
            .ok_or(GmaError::GttSetupFailed)
    }

    pub fn fence_pitch(&self) -> Result<u32, GmaError> {
        let denom = self.tiling.tile_width_units() * 4;
        Ok(self.stride_bytes()?.div_ceil(denom))
    }

    pub fn first_page(&self) -> Result<u32, GmaError> {
        Ok(self.offset / GTT_PAGE_SIZE)
    }

    pub fn page_count(&self) -> Result<u32, GmaError> {
        Ok(self.required_bytes()?.div_ceil(GTT_PAGE_SIZE))
    }

    pub fn last_page(&self) -> Result<u32, GmaError> {
        let first = self.first_page()?;
        let count = self.page_count()?;
        first
            .checked_add(count)
            .and_then(|v| v.checked_sub(1))
            .ok_or(GmaError::GttSetupFailed)
    }

    pub const fn plane_surface_offset(&self) -> u32 {
        self.offset & 0xffff_f000
    }

    /// Fill the visible framebuffer area with opaque black (XRGB8888
    /// `0xff000000`).
    ///
    /// This matches libgfxinit's `Framebuffer_Filler.Fill`, which
    /// `Setup_Default_FB (Clear => true)` runs before the framebuffer is handed
    /// to a payload. It deliberately does not stamp a bring-up test pattern
    /// into memory that the payload will own.
    ///
    /// # Safety
    ///
    /// `base_addr` must be CPU-accessible memory for at least
    /// `required_bytes()` bytes, and no other agent may concurrently mutate the
    /// same framebuffer while this runs.
    pub unsafe fn fill_opaque_black(&self) -> Result<(), GmaError> {
        self.validate_fits(self.required_bytes()?)?;
        let base = self.base_addr as *mut u32;
        let stride = self.stride as usize;
        for y in 0..self.height as usize {
            // SAFETY: caller guarantees that the framebuffer mapping covers
            // the visible surface and that nothing else mutates it, and
            // `validate_fits` checked the stride arithmetic above.
            let row = unsafe {
                core::slice::from_raw_parts_mut(base.add(y * stride), self.width as usize)
            };
            row.fill(0xff00_0000);
        }
        Ok(())
    }

    pub const fn to_framebuffer_info(self) -> FramebufferInfo {
        match self.pixel_format {
            PixelFormat::Xrgb8888 => FramebufferInfo {
                base_addr: self.base_addr,
                width: self.width,
                height: self.height,
                stride: self.stride,
                bits_per_pixel: 32,
                red_pos: 16,
                red_size: 8,
                green_pos: 8,
                green_size: 8,
                blue_pos: 0,
                blue_size: 8,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FramebufferConfig {
    pub width: u32,
    pub height: u32,
    pub bits_per_pixel: u8,
    pub stride: Option<u32>,
    pub v_stride: Option<u32>,
    pub start_x: u32,
    pub start_y: u32,
    pub offset: u32,
    pub tiling: TilingMode,
    pub rotation: Rotation,
    pub preferred_mode: crate::gma::config::PreferredMode,
    /// Optional board-policy mode. Used directly by `PreferredMode::Fixed` and
    /// as fallback for `PreferredMode::VbtPanel`.
    pub fallback_mode: Option<crate::gma::mode::FallbackMode>,
    pub scaling: ScalingPolicy,
}

impl FramebufferConfig {
    /// Standard linear XRGB8888 framebuffer whose mode comes from monitor EDID.
    ///
    /// `fallback` seeds the layout; EDID failure skips the connector rather
    /// than treating a stored mode as evidence that a display is present.
    /// Use `PreferredMode::Fixed` explicitly to force a mode without probing.
    #[must_use]
    pub const fn edid(fallback: crate::gma::mode::FallbackMode) -> Self {
        Self {
            width: fallback.width as u32,
            height: fallback.height as u32,
            bits_per_pixel: 32,
            stride: None,
            v_stride: None,
            start_x: 0,
            start_y: 0,
            offset: 0,
            tiling: TilingMode::Linear,
            rotation: Rotation::None,
            preferred_mode: crate::gma::config::PreferredMode::Edid,
            fallback_mode: Some(fallback),
            scaling: ScalingPolicy::None,
        }
    }

    /// Standard linear XRGB8888 framebuffer whose mode comes from the VBT panel.
    ///
    /// `fallback` is used when the VBT does not provide a usable native panel mode.
    #[must_use]
    pub const fn vbt_panel(fallback: crate::gma::mode::FallbackMode) -> Self {
        Self {
            width: fallback.width as u32,
            height: fallback.height as u32,
            bits_per_pixel: 32,
            stride: None,
            v_stride: None,
            start_x: 0,
            start_y: 0,
            offset: 0,
            tiling: TilingMode::Linear,
            rotation: Rotation::None,
            preferred_mode: crate::gma::config::PreferredMode::VbtPanel,
            fallback_mode: Some(fallback),
            scaling: ScalingPolicy::None,
        }
    }

    pub fn pixel_format(&self) -> Result<PixelFormat, GmaError> {
        match self.bits_per_pixel {
            32 => Ok(PixelFormat::Xrgb8888),
            _ => Err(GmaError::ModeUnavailable),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_framebuffers_encode_only_the_mode_source_difference() {
        let fallback = crate::gma::mode::FallbackMode {
            width: 1024,
            height: 768,
            refresh_hz: 60,
        };
        let edid = FramebufferConfig::edid(fallback);
        let panel = FramebufferConfig::vbt_panel(fallback);
        assert_eq!(edid.preferred_mode, crate::gma::config::PreferredMode::Edid);
        assert_eq!(
            panel.preferred_mode,
            crate::gma::config::PreferredMode::VbtPanel
        );
        assert_eq!(edid.fallback_mode, panel.fallback_mode);
        assert_eq!(edid.width, panel.width);
        assert_eq!(edid.height, panel.height);
    }

    #[test]
    fn fill_opaque_black_writes_visible_pixels_only() {
        // libgfxinit requires a linear stride to be 64-byte aligned
        // (`Tile_Width (Linear) = 16` u32 units).
        let mut backing = [0u32; 32];
        let surface = SurfaceConfig {
            base_addr: backing.as_mut_ptr() as u64,
            width: 2,
            height: 2,
            stride: 16,
            v_stride: 2,
            start_x: 0,
            start_y: 0,
            offset: 0,
            tiling: TilingMode::Linear,
            rotation: Rotation::None,
            pixel_format: PixelFormat::Xrgb8888,
        };
        // SAFETY: `backing` covers a 2x2 surface with stride 4 u32 pixels.
        unsafe { surface.fill_opaque_black().unwrap() };
        assert_eq!(backing[0], 0xff00_0000);
        assert_eq!(backing[1], 0xff00_0000);
        assert_eq!(backing[2], 0);
        assert_eq!(backing[15], 0);
        assert_eq!(backing[16], 0xff00_0000);
        assert_eq!(backing[17], 0xff00_0000);
        assert_eq!(backing[18], 0);
    }
}
