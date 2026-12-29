use crate::gma::types::Port;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreferredMode {
    /// Use `framebuffer.fallback_mode` as the fixed board-policy mode.
    Fixed,
    /// Use the VBT panel fixed mode, falling back to `framebuffer.fallback_mode`
    /// when no VBT panel mode is available.
    VbtPanel,
    /// Use EDID/DDC probing to select the first compatible candidate mode.
    Edid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputConfig {
    pub port: Port,
    pub enabled: bool,
}
