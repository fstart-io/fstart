#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GmaError {
    PciDeviceMissing,
    MmioUnavailable,
    VbtMissing,
    VbtInvalid,
    ModeUnavailable,
    PllNoSolution,
    UnsupportedPort,
    UnsupportedPlatform,
    InvalidConfig,
    GttSetupFailed,
    Timeout,
    HardwareError,
}

impl GmaError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PciDeviceMissing => "PciDeviceMissing",
            Self::MmioUnavailable => "MmioUnavailable",
            Self::VbtMissing => "VbtMissing",
            Self::VbtInvalid => "VbtInvalid",
            Self::ModeUnavailable => "ModeUnavailable",
            Self::PllNoSolution => "PllNoSolution",
            Self::UnsupportedPort => "UnsupportedPort",
            Self::UnsupportedPlatform => "UnsupportedPlatform",
            Self::InvalidConfig => "InvalidConfig",
            Self::GttSetupFailed => "GttSetupFailed",
            Self::Timeout => "Timeout",
            Self::HardwareError => "HardwareError",
        }
    }
}
