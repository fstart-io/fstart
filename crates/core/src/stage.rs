//! Stage build metadata.

#[cfg(feature = "host")]
use heapless::String as HString;

/// Stage name for the Intel CAR-teardown loader (`ENTRY(_start_postcar)`).
pub const POSTCAR_STAGE_NAME: &str = "postcar";

#[derive(Debug, Clone)]
#[cfg_attr(feature = "host", derive(serde::Serialize, serde::Deserialize))]
#[expect(
    clippy::large_enum_variant,
    reason = "no_std: can't Box heapless containers"
)]
#[cfg(feature = "host")]
pub enum StageLayout {
    Monolithic(MonolithicConfig),
    MultiStage(heapless::Vec<StageConfig, 8>),
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "host", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "host", serde(deny_unknown_fields))]
#[cfg(feature = "host")]
pub struct MonolithicConfig {
    #[cfg_attr(feature = "host", serde(default))]
    pub build: StageBuildConfig,
    pub load_addr: u64,
    pub stack_size: u32,
    #[cfg_attr(feature = "host", serde(default))]
    pub heap_size: Option<u32>,
    /// Explicit RAM address for data/BSS/stack on XIP builds.
    #[cfg_attr(feature = "host", serde(default))]
    pub data_addr: Option<u64>,
    /// Loaded externally (e.g. AMD PSP), not carried in the FFS.
    #[cfg_attr(
        feature = "host",
        serde(default, skip_serializing_if = "core::ops::Not::not")
    )]
    pub external: bool,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "host", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "host", serde(deny_unknown_fields))]
#[cfg(feature = "host")]
pub struct StageConfig {
    pub name: HString<32>,
    #[cfg_attr(feature = "host", serde(default))]
    pub build: StageBuildConfig,
    /// `0` for top-aligned x86_64 ROM/XIP bootblock.
    #[cfg_attr(feature = "host", serde(default))]
    pub load_addr: u64,
    pub stack_size: u32,
    #[cfg_attr(feature = "host", serde(default))]
    pub heap_size: Option<u32>,
    pub runs_from: RunsFrom,
    #[cfg_attr(feature = "host", serde(default = "default_stage_compression"))]
    pub compression: crate::ffs::Compression,
    #[cfg_attr(feature = "host", serde(default))]
    pub data_addr: Option<u64>,
}

#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "host", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "host", serde(deny_unknown_fields))]
#[cfg(feature = "host")]
pub struct StageBuildConfig {
    #[cfg_attr(feature = "host", serde(default))]
    pub firmware_image: Option<FirmwareImageConfig>,
    #[cfg_attr(feature = "host", serde(default))]
    pub verify_firmware: bool,
    #[cfg_attr(feature = "host", serde(default))]
    pub load_next_stage: Option<HString<32>>,
    #[cfg_attr(feature = "host", serde(default))]
    pub payload: bool,
    #[cfg_attr(feature = "host", serde(default))]
    pub fdt: bool,
    #[cfg_attr(feature = "host", serde(default))]
    pub pci: bool,
    #[cfg_attr(feature = "host", serde(default))]
    pub acpi: bool,
    #[cfg_attr(feature = "host", serde(default))]
    pub smbios: bool,
    #[cfg_attr(feature = "host", serde(default))]
    pub mp: Option<MpBuildConfig>,
}

#[derive(Debug, Clone, Copy, Default)]
#[cfg_attr(feature = "host", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "host", serde(deny_unknown_fields))]
#[cfg(feature = "host")]
pub struct FirmwareImageConfig {
    #[cfg_attr(feature = "host", serde(default))]
    pub temp_ram_buffer: Option<TempRamBuffer>,
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "host", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "host", serde(deny_unknown_fields))]
#[cfg(feature = "host")]
pub struct MpBuildConfig {
    pub max_cpus: u16,
    #[cfg_attr(feature = "host", serde(default))]
    pub smm: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "host", derive(serde::Serialize, serde::Deserialize))]
#[cfg(feature = "host")]
pub enum RunsFrom {
    Rom,
    Ram,
}

#[cfg(feature = "host")]
fn default_stage_compression() -> crate::ffs::Compression {
    crate::ffs::Compression::None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "host", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "host", serde(deny_unknown_fields))]
pub struct TempRamBuffer {
    pub base: u64,
    pub size: u64,
}
