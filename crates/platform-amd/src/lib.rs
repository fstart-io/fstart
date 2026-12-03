// SPDX-License-Identifier: MIT OR Apache-2.0
//! The AMD SoCs and their boot flow. Every SoC from Family 17h on is
//! PSP-booted: it starts in PSP-trained DRAM, never Intel CAR. A SoC
//! composes the driver's IP blocks into its silicon init ([`soc::Init`]),
//! which the phases of the flow ([`flow`]) call, and says what the flow's
//! services need of it ([`flow::Soc`]): [`picasso`], [`zeppelin`],
//! [`naples`], [`rome`], [`milan`], [`genoa`], [`siena`] and [`turin`].
//! The SoCs made of dies share their part of that ([`noncar`]), the SoCs
//! of the SP3 socket theirs ([`sp3`]), and Genoa and Siena their I/O die's
//! ([`rs`]); a board's paired SP5 flash carries Genoa and Turin ([`sp5`]).
//! A board is [`board::Board`]; docs/amd-structure.md says where AMD code
//! goes.
#![cfg_attr(not(any(test, feature = "host")), no_std)]
extern crate alloc;
/// RO/A/B firmware update support (SP3 and RS/Siena).
pub mod ab;
/// The ACPI tables, for every SoC.
pub mod acpi;
/// What a board is to the platform.
pub mod board;

/// How the FFS stores what this platform's stages load. The host plan
/// compresses each image with its constant and the stage loading it passes
/// `codec` of the same constant, so a stage links only the decoders it uses.
pub mod compression {
    use fstart_core::Compression;
    /// The payload's files, loaded by the stage.
    pub const PAYLOAD: Compression = Compression::Lz4;
}

/// The boot flow, for every SoC.
pub mod flow;
pub mod genoa;
/// The host build plan, for every board.
#[cfg(feature = "host")]
pub mod host;
pub mod iod;
/// The reset image's DRAM layout and boot flash, for every SoC.
pub mod layout;
/// The boot media mount every AMD flow shares.
#[cfg(feature = "media")]
pub mod media;
/// The memory map, for every SoC.
pub mod memory;
pub mod milan;
/// MP init, for every flow.
pub mod mp;
pub mod naples;
pub mod noncar;
/// The user's option overrides, for every SoC.
pub mod options;
pub mod picasso;
pub mod rome;
pub mod rs;
pub mod siena;
/// The SMBIOS tables, for every SoC.
pub mod smbios;
/// SMM for every SoC: the SMRAM configuration, the FCH as the SMI owner
/// and the handler; a board's `smm.rs` binds its handler with
/// `fstart_platform_amd::smm::smm_bin!`.
pub mod smm;
/// The SoCs made of dies: their IP blocks and the order they come up in.
pub mod soc;
/// The SP3 socket: Naples, Rome and Milan.
pub mod sp3;
/// The paired SP5 flash: a half for Genoa, a half for Turin.
pub mod sp5;
/// Measured boot on a discrete TPM, for every SoC.
#[cfg(all(feature = "stage-runtime", target_os = "none"))]
pub mod tpm;
/// The SMM handler's installation in TSEG, for every SoC.
#[cfg(all(feature = "stage-runtime", target_os = "none"))]
pub mod tseg;
/// Turin: the Breithorn I/O die in SP5.
pub mod turin;
pub mod zeppelin;
#[cfg(any(feature = "stage-runtime", feature = "ab-ro"))]
#[doc(hidden)]
pub use fstart_stage as __stage;

/// Declare the board's stage `main`: `fstart_platform_amd::entry!(main);`
#[macro_export]
macro_rules! entry {
    ($main:path) => {
        $crate::__stage::stage_bin!(main: $main);
    };
}
#[cfg(feature = "host")]
fn deserialize_opt_flag<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<bool>, D::Error> {
    fstart_image_build::plan::option_value::flag(deserializer).map(Some)
}

#[cfg(feature = "host")]
fn deserialize_opt_u32<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u32>, D::Error> {
    let Some(v) = fstart_image_build::plan::option_value::integer(deserializer)? else {
        return Ok(None);
    };
    u32::try_from(v)
        .map(Some)
        .map_err(|_| serde::de::Error::custom("value exceeds u32::MAX"))
}

/// The `--option`s of every AMD board's host plan: where the PSP
/// firmware comes from, optional RO/A/B update build controls, and the
/// direct x86 Linux launcher's settings.
#[cfg(feature = "host")]
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct HostOptions {
    /// The directory the PSP firmware is packed from (`--blobs`, or
    /// extracted by fbuild from `--donor`). The plan names it
    /// `fstart_image_build::files::BLOBS_DIR`, not by where it is: the
    /// image steps read it there, and what the plan compiles is the same
    /// for every directory.
    pub blobs: Option<String>,
    /// Keep all vendor APCB files from `--blobs`/`--donor` instead of
    /// synthesizing the v3 override (`0x60/0`, `0x68/8`) and event-store
    /// (`0x60/1`, `0x68/9`) slots from scratch (`--option vendor-apcb=true`).
    #[serde(deserialize_with = "deserialize_bool_or_str")]
    pub vendor_apcb: bool,
    /// Enable RO/A/B firmware update layout and two-stage (`ro` + RW `stage`)
    /// build. Defaults to `false` when omitted.
    #[serde(deserialize_with = "deserialize_opt_flag")]
    pub ab: Option<bool>,
    /// Firmware version embedded in the signed RW slot `Root` (A/B builds only;
    /// defaults to `1`).
    #[serde(deserialize_with = "deserialize_opt_u32")]
    pub fw_version: Option<u32>,
    /// Anti-rollback security version embedded in the signed RW slot `Root`
    /// (A/B builds only; defaults to `1`).
    #[serde(deserialize_with = "fstart_image_build::plan::option_value::integer")]
    pub security_version: Option<u64>,
    /// Embed the public development UEFI capsule verification certificate in
    /// the RW stage (for local/CI testing only; off by default).
    #[serde(deserialize_with = "fstart_image_build::plan::option_value::flag")]
    pub dev_keys: bool,
    /// Fault-injection hook for automated A/B rollback testing: trigger a cold
    /// reset before confirming a trial boot (requires `dev-keys=true`).
    #[serde(deserialize_with = "fstart_image_build::plan::option_value::flag")]
    pub fail_trial: bool,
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

/// Every board's host adapter, the `HostPlan` fbuild's plan runner calls.
#[cfg(feature = "host")]
pub use host::Plan;
