use crate::gma::error::GmaError;
use crate::gma::framebuffer::SurfaceConfig;
use crate::gma::regs::{DSPCNTR, DSPTILEOFF, PLANE_SIZE};
use crate::gma::types::{Pipe, Plane};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlaneAddressModel {
    /// Pre-i965/Pineview-style base address register (`DSPADDR`).
    Address,
    /// i965+/GM965-style surface register (`DSPSURF`).
    Surface,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PlaneConfig {
    pub plane: Plane,
    pub pipe: Pipe,
    pub address_model: PlaneAddressModel,
    pub surface: SurfaceConfig,
}

impl PlaneConfig {
    pub const fn new(
        plane: Plane,
        pipe: Pipe,
        address_model: PlaneAddressModel,
        surface: SurfaceConfig,
    ) -> Self {
        Self {
            plane,
            pipe,
            address_model,
            surface,
        }
    }

    pub fn stride_bytes(self) -> Result<u32, GmaError> {
        self.surface.stride_bytes()
    }

    /// Legacy (pre-DSPSURF) plane address: the aperture offset plus the linear
    /// start offset, matching libgfxinit's `DSPLINOFF`/`DSPADDR` write for
    /// Gen3.
    pub fn aperture_linear_address(self) -> Result<u32, GmaError> {
        Ok(self.surface.plane_surface_offset() | self.linear_offset_bytes()?)
    }

    pub fn linear_offset_bytes(self) -> Result<u32, GmaError> {
        self.surface
            .start_y
            .checked_mul(self.surface.stride)
            .and_then(|pixels| pixels.checked_add(self.surface.start_x))
            .and_then(|pixels| pixels.checked_mul(self.surface.pixel_format.bytes_per_pixel()))
            .ok_or(GmaError::GttSetupFailed)
    }

    pub const fn tile_offset(self) -> u32 {
        DSPTILEOFF::START_Y.val(self.surface.start_y).value
            | DSPTILEOFF::START_X.val(self.surface.start_x).value
    }

    pub const fn legacy_tiling_bits(self) -> u32 {
        match self.surface.tiling {
            crate::gma::framebuffer::TilingMode::Linear => 0,
            crate::gma::framebuffer::TilingMode::X => DSPCNTR::TILED_SURFACE::SET.value,
            // Legacy DSPCNTR cannot express Y tiling; libgfxinit leaves this as zero.
            crate::gma::framebuffer::TilingMode::Y => 0,
        }
    }

    pub fn encoded_size(self) -> Result<u32, GmaError> {
        let width = u16::try_from(self.surface.width).map_err(|_| GmaError::ModeUnavailable)?;
        let height = u16::try_from(self.surface.height).map_err(|_| GmaError::ModeUnavailable)?;
        Ok(encode_size(width, height))
    }
}

pub(crate) const fn encode_size(width: u16, height: u16) -> u32 {
    PLANE_SIZE::HEIGHT_MINUS_ONE.val((height as u32) - 1).value
        | PLANE_SIZE::WIDTH_MINUS_ONE.val((width as u32) - 1).value
}

pub(crate) const fn primary_for_pipe(pipe: Pipe) -> Plane {
    match pipe {
        Pipe::A => Plane::PrimaryA,
        Pipe::B => Plane::PrimaryB,
        Pipe::C => Plane::PrimaryC,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gma::framebuffer::PixelFormat;

    #[test]
    fn legacy_aperture_address_combines_offset_and_linear_start() {
        let surface = SurfaceConfig {
            base_addr: 0xd000_0000 + 0x4000,
            width: 64,
            height: 64,
            stride: 64,
            v_stride: 64,
            start_x: 2,
            start_y: 3,
            offset: 0x0000_4000,
            tiling: crate::gma::framebuffer::TilingMode::Linear,
            rotation: crate::gma::framebuffer::Rotation::None,
            pixel_format: PixelFormat::Xrgb8888,
        };
        let plane = PlaneConfig::new(
            Plane::PrimaryA,
            Pipe::A,
            PlaneAddressModel::Address,
            surface,
        );
        assert_eq!(
            plane.aperture_linear_address().unwrap(),
            0x4000 | ((3 * 64 + 2) * 4)
        );
    }
}
