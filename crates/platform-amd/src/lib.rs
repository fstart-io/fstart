// SPDX-License-Identifier: MIT OR Apache-2.0
#![cfg_attr(not(any(test, feature = "host")), no_std)]
extern crate alloc;
pub mod acpi;
pub mod am4;
pub mod board;

pub mod compression {
    use fstart_core::Compression;
    pub const PAYLOAD: Compression = Compression::Lz4;
    pub const STAGE: Compression = Compression::Lz4;
}

pub mod flow;
pub mod genoa;
#[cfg(feature = "host")]
pub mod host;
pub mod iod;
pub mod layout;
#[cfg(feature = "media")]
pub mod media;
pub mod memory;
pub mod milan;
pub mod mp;
pub mod naples;
pub mod noncar;
pub mod options;
pub mod phoenix;
pub mod picasso;
#[cfg(all(feature = "bundle", target_os = "none"))]
pub(crate) mod restore;
pub mod rome;
pub mod rs;
/// The memory map and boot media of the server SoCs.
#[cfg(all(feature = "bundle", target_os = "none"))]
pub(crate) mod server;
pub mod siena;
pub mod silicon;
pub mod smbios;
pub mod smm;
pub mod soc;
pub mod sp3;
pub mod sp5;
#[cfg(all(feature = "bundle", target_os = "none"))]
pub mod tpm;
#[cfg(all(feature = "bundle", target_os = "none"))]
pub mod tseg;
pub mod turin;
pub mod zeppelin;
#[cfg(feature = "bundle")]
#[doc(hidden)]
pub use fstart_stage as __stage;

#[macro_export]
macro_rules! entry {
    ($main:path) => {
        $crate::__stage::stage_bin!(main: $main);
    };
}
#[cfg(feature = "host")]
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct HostOptions {
    pub blobs: Option<String>,
    /// Keep vendor APCB files instead of synthesizing v3 override (`0x60/0`, `0x68/8`)
    /// and event-store (`0x60/1`, `0x68/9`) slots.
    #[serde(deserialize_with = "deserialize_bool_or_str")]
    pub vendor_apcb: bool,
    /// SP3 flash layout: `plain` (default), `ro-a`, or `ro-a-b`.
    pub layout: Option<String>,
    #[serde(flatten)]
    pub x86_linux: fstart_image_build::plan::X86LinuxOptions,
}

#[cfg(feature = "host")]
fn deserialize_bool_or_str<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum BoolOrStr {
        Bool(bool),
        Str(alloc::string::String),
    }
    match BoolOrStr::deserialize(deserializer)? {
        BoolOrStr::Bool(b) => Ok(b),
        BoolOrStr::Str(s) => match s.as_str() {
            "true" | "1" | "yes" => Ok(true),
            "false" | "0" | "no" => Ok(false),
            _ => Err(serde::de::Error::custom(alloc::format!(
                "expected boolean or true/false string, got {s:?}"
            ))),
        },
    }
}

#[cfg(feature = "host")]
pub use host::Plan;
