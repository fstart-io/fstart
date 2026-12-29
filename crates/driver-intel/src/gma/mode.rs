use bitflags::bitflags;

use crate::gma::error::GmaError;

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ModeFlags: u32 {
        const PHSYNC = 1 << 0;
        const NHSYNC = 1 << 1;
        const PVSYNC = 1 << 2;
        const NVSYNC = 1 << 3;
        const INTERLACE = 1 << 4;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mode {
    pub hdisplay: u16,
    pub hsync_start: u16,
    pub hsync_end: u16,
    pub htotal: u16,
    pub vdisplay: u16,
    pub vsync_start: u16,
    pub vsync_end: u16,
    pub vtotal: u16,
    pub pixel_clock_khz: u32,
    pub flags: ModeFlags,
    /// Bits per colour the sink asks for (EDID 1.4 digital input depth,
    /// clamped to 8), or `None` for the port's default (libgfxinit
    /// `Auto_BPC`).
    pub bpc: Option<u8>,
}

impl Mode {
    pub const XGA_1024X768_60: Self = Self {
        hdisplay: 1024,
        hsync_start: 1048,
        hsync_end: 1184,
        htotal: 1344,
        vdisplay: 768,
        vsync_start: 771,
        vsync_end: 777,
        vtotal: 806,
        pixel_clock_khz: 65_000,
        flags: ModeFlags::NHSYNC.union(ModeFlags::NVSYNC),
        bpc: None,
    };

    pub const fn is_valid(&self) -> bool {
        self.hdisplay != 0
            && self.vdisplay != 0
            && self.pixel_clock_khz != 0
            && self.hdisplay <= self.hsync_start
            && self.hsync_start <= self.hsync_end
            && self.hsync_end <= self.htotal
            && self.vdisplay <= self.vsync_start
            && self.vsync_start <= self.vsync_end
            && self.vsync_end <= self.vtotal
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FallbackMode {
    pub width: u16,
    pub height: u16,
    pub refresh_hz: u16,
}

impl FallbackMode {
    pub fn to_mode(self) -> Result<Mode, GmaError> {
        match (self.width, self.height, self.refresh_hz) {
            (1024, 768, 60) => Ok(Mode::XGA_1024X768_60),
            _ => Err(GmaError::ModeUnavailable),
        }
    }
}
