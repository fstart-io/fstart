//! Linear framebuffer handoff service.

#[derive(Debug, Clone, Copy)]
pub struct FramebufferInfo {
    pub base_addr: u64,
    pub width: u32,
    pub height: u32,
    /// Pixels per scanline.
    pub stride: u32,
    pub bits_per_pixel: u8,
    pub red_pos: u8,
    pub red_size: u8,
    pub green_pos: u8,
    pub green_size: u8,
    pub blue_pos: u8,
    pub blue_size: u8,
}

pub trait Framebuffer: Send + Sync {
    fn info(&self) -> FramebufferInfo;
}
