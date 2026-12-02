//! Concrete host execution contract. Platforms choose policy before emitting it.
//! This is transport, not a board-authored workflow or hardware lifecycle DSL.
use crate::plan::Span;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildPlan {
    pub payload: String,
    /// The ISA every stage in this plan targets, stated once by the
    /// platform resolver (board manifests do not restate it for the plan).
    pub platform: fstart_core::Platform,
    pub units: Vec<CompilationUnit>,
    /// Units contributing stage binaries, in image-directory order.
    pub stages: Vec<String>,
    /// Image composition steps, executed in order after the compilation
    /// units: each step consumes stage binaries and the artefacts of the
    /// earlier steps it names. Empty means compiler/check/editor support
    /// only: no image, flash or run contract. Never infer compiler
    /// selections or artifact dependencies from the image steps.
    pub images: Vec<ImageStep>,
    pub inputs: Vec<InputFile>,
    /// How to run the built image under QEMU, if the platform offers an
    /// emulator equivalent. Host-only data: it never reaches firmware.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<crate::run::RunRecipe>,
    /// The options the build offers (`fbuild options`), from the board's
    /// option sets.
    #[serde(default, skip_serializing_if = "crate::options::Options::is_empty")]
    pub options: crate::options::Options,
    /// Host-side update and UEFI FMP capsule packaging contract, if the board
    /// supports RO/A or RO/A/B firmware updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<FirmwareUpdateContract>,
    /// Whether this board also accepts `--option ab=true` for RO/A/B firmware
    /// updates without being a separate hardware variant.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ab_supported: bool,
}

/// Host-side firmware update contract for RO/A and RO/A/B boards.
///
/// Emitted by the platform resolver into [`BuildPlan`] so [`crate::bundle::Bundle::assemble`],
/// `fbuild compose-bundle`, and the browser WebUI can package donor-free RW slot
/// updates (`{board}-rw-slot.bin`) and PKCS#7-signed UEFI FMP capsules (`{board}.cap`)
/// without hardcoding board geometry.
/// Maximum RW slot size accepted by [`FirmwareUpdateContract::validate`] (64 MiB).
/// Bounds in-memory slot padding and capsule allocations against untrusted plans.
pub const MAX_UPDATE_SLOT_SIZE: u32 = 64 * 1024 * 1024;

/// Logical RMAP region target supported by CrabEFI's slot-independent capsule backend.
pub const UPDATE_RMAP_REGION: &str = "RW_SLOT";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirmwareUpdateContract {
    /// Stable board/product ESRT system-firmware class GUID (UEFI mixed-endian).
    pub firmware_guid: [u8; 16],
    /// Size of one RW slot in bytes (non-zero multiple of the 4 KiB erase sector,
    /// bounded by [`MAX_UPDATE_SLOT_SIZE`]).
    pub slot_size: u32,
    /// `true` for RO/A/B dual slots, `false` for RO/A single slot.
    pub ab: bool,
    /// Default `lowest_supported_version` advertised in FMP `MSS1` headers.
    pub lowest_supported_version: u32,
    /// Logical RMAP region name targeted by capsules (must be `"RW_SLOT"`).
    pub rmap_region: String,
    /// Whether this build's RO/ramstage firmware actually embeds at least one
    /// trusted PKCS#7 capsule verification certificate.
    #[serde(default)]
    pub capsule_trust_provisioned: bool,
}

impl FirmwareUpdateContract {
    pub fn validate(&self) -> Result<(), String> {
        if self.firmware_guid == [0u8; 16] {
            return Err("firmware update contract must declare a non-zero ESRT GUID".into());
        }
        let slot_size = self.slot_size as usize;
        if slot_size < fstart_ffs::root::ROOT_SIZE
            || self.slot_size > MAX_UPDATE_SLOT_SIZE
            || !slot_size.is_multiple_of(fstart_ffs::slot_state::SECTOR_SIZE)
        {
            return Err(format!(
                "firmware update slot_size {:#x} must be a non-zero multiple of {:#x} and at most {:#x}",
                self.slot_size,
                fstart_ffs::slot_state::SECTOR_SIZE,
                MAX_UPDATE_SLOT_SIZE,
            ));
        }
        if self.rmap_region != UPDATE_RMAP_REGION {
            return Err(format!(
                "invalid firmware update rmap_region '{}' (expected '{UPDATE_RMAP_REGION}')",
                self.rmap_region
            ));
        }
        Ok(())
    }

    /// Format the UEFI mixed-endian `firmware_guid` as a canonical uppercase UUID string.
    pub fn guid_string(&self) -> String {
        let g = &self.firmware_guid;
        let d1 = u32::from_le_bytes([g[0], g[1], g[2], g[3]]);
        let d2 = u16::from_le_bytes([g[4], g[5]]);
        let d3 = u16::from_le_bytes([g[6], g[7]]);
        format!(
            "{d1:08X}-{d2:04X}-{d3:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
            g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15]
        )
    }
}

/// One image-format operation in a plan. The format's config type and its
/// execution live with the format in this crate (`crate::image_steps`
/// dispatches); tools executing a plan never match on formats themselves.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageStep {
    pub name: String,
    pub operation: ImageOperation,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ImageOperation {
    /// The signed fstart firmware filesystem over the stage binaries.
    Ffs(Box<FfsAssembly>),
    /// An AMD EFS flash image: PSP firmware, the stage the PSP loads and
    /// the artefact of the FFS step it names in its window, if any.
    AmdEfs(Box<crate::amd::assembly::AmdAssembly>),
    /// Two independently linked AMD EFS images in fixed lower/upper order.
    AmdEfsPair(Box<[crate::amd::assembly::AmdAssembly; 2]>),
    /// An AMD halved flash: the artefact of the FFS step it names and
    /// the PSP-copied stage unit composed per repeated 16 MiB boot half.
    AmdHalvedFlash(Box<crate::amd::halved_flash::AmdHalvedFlashAssembly>),
    /// An x86 flash mapped below 4 GiB: the artefact of the FFS step it
    /// names at its offset and the linked stage's flash segments.
    X86Flash(Box<crate::x86_flash::X86FlashAssembly>),
    /// An x86 RO/A or RO/A/B flash mapped below 4 GiB: top-aligned RO ELF
    /// segments, `SLOT_STATE` journal, and `RW_A`(/`RW_B`) populated from
    /// the consumed RW-slot FFS step.
    X86AbFlash(Box<crate::x86_flash::X86AbFlashAssembly>),
}

impl ImageOperation {
    /// The earlier FFS step whose artefact the operation consumes.
    pub fn consumes(&self) -> Option<&str> {
        match self {
            Self::Ffs(_) => None,
            Self::AmdEfsPair(pair) => pair
                .iter()
                .find_map(|image| image.ffs.as_ref())
                .map(|window| window.step.as_str()),
            Self::AmdEfs(image) => image.ffs.as_ref().map(|window| window.step.as_str()),
            Self::AmdHalvedFlash(image) => Some(&image.ffs),
            Self::X86Flash(image) => Some(&image.ffs),
            Self::X86AbFlash(image) => Some(&image.ffs),
        }
    }

    /// The names of the plan inputs (`--input NAME=PATH`) the operation
    /// can consume.
    pub fn inputs(&self) -> &'static [&'static str] {
        match self {
            Self::Ffs(_) => FfsAssembly::INPUTS,
            Self::AmdEfs(_)
            | Self::AmdEfsPair(_)
            | Self::AmdHalvedFlash(_)
            | Self::X86Flash(_)
            | Self::X86AbFlash(_) => &[],
        }
    }
}

impl ImageStep {
    pub fn new(name: impl Into<String>, operation: ImageOperation) -> Self {
        Self {
            name: name.into(),
            operation,
        }
    }

    /// The name of a plan's FFS step.
    pub const FFS: &'static str = "ffs";

    pub fn ffs(assembly: FfsAssembly) -> Self {
        Self::new(Self::FFS, ImageOperation::Ffs(Box::new(assembly)))
    }
}

impl From<FfsAssembly> for ImageStep {
    fn from(image: FfsAssembly) -> Self {
        Self::ffs(image)
    }
}

impl BuildPlan {
    /// The plan's FFS step (a plan has at most one), if it has one.
    pub fn ffs_step(&self) -> Option<(&str, &FfsAssembly)> {
        self.images.iter().find_map(|step| match &step.operation {
            ImageOperation::Ffs(image) => Some((step.name.as_str(), image.as_ref())),
            _ => None,
        })
    }

    /// The plan's FFS step configuration, if it has one.
    pub fn ffs_assembly(&self) -> Result<&FfsAssembly, String> {
        self.ffs_step()
            .map(|(_, image)| image)
            .ok_or_else(|| "plan has no image assembly/run/flash contract".into())
    }

    pub fn bootstrap(&self) -> &[(String, BootstrapRole)] {
        match self.ffs_assembly() {
            Ok(image) => &image.bootstrap,
            Err(_) => &[],
        }
    }

    pub fn resolve_workspace_inputs(
        &mut self,
        root: &std::path::Path,
        board: &std::path::Path,
    ) -> Result<(), String> {
        for step in &mut self.images {
            if let ImageOperation::Ffs(image) = &mut step.operation {
                image.resolve_workspace_inputs(root, board)?;
            }
        }
        Ok(())
    }

    pub fn config(&self, name: &str) -> Result<fstart_core::BoardConfig, String> {
        self.ffs_assembly()?.config(name)
    }

    /// Build the [`crate::capsule::AbDeploymentManifest`] describing this plan's
    /// RO/A or RO/A/B flash layout, if the plan declares an update contract and
    /// an A/B image step.
    pub fn ab_deployment_manifest(
        &self,
        board: &str,
        image_family: Option<[u8; 16]>,
    ) -> Option<crate::capsule::AbDeploymentManifest> {
        let contract = self.update.as_ref()?;
        let (slot_layout, bios_size, ro_offset, ro_size) =
            self.images.iter().find_map(|step| match &step.operation {
                ImageOperation::X86AbFlash(image) => {
                    let bios_size = u32::try_from(image.size).ok()?;
                    let ro_size = bios_size.checked_sub(image.ro_offset)?;
                    Some((
                        image.slot_layout,
                        Some(bios_size),
                        Some(image.ro_offset),
                        Some(ro_size),
                    ))
                }
                ImageOperation::AmdHalvedFlash(image) => {
                    image.compose.ab.map(|ab| (ab, None, None, None))
                }
                ImageOperation::AmdEfs(image) => image.ab.map(|ab| (ab, None, None, None)),
                _ => None,
            })?;
        Some(crate::capsule::AbDeploymentManifest {
            format_version: crate::capsule::AB_MANIFEST_VERSION,
            board: board.to_string(),
            firmware_guid: contract.firmware_guid,
            image_family,
            bios_size,
            ro_offset,
            ro_size,
            slot_layout,
            lowest_supported_version: contract.lowest_supported_version,
        })
    }
}

/// Boot-ROM image format the first stage must carry, if the SoC's boot
/// ROM requires one. Host-side only: the linker emits the header
/// sections and the FFS assembler patches their length/checksum fields;
/// firmware never reads this value, which is why it lives in the image
/// builder and not in `fstart-core`'s runtime board config.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BootImageFormat {
    /// No boot-ROM header — the binary starts with `.text.entry`.
    #[default]
    None,
    /// Allwinner eGON.BT0: branch over the header at 0x00, `"eGON.BT0"`
    /// magic at 0x04, word-add checksum at 0x0C and total length
    /// (512-byte aligned) at 0x10, patched post-build like U-Boot's
    /// `mksunxiboot`. Required by every Allwinner BROM (sun4i..sun20i).
    AllwinnerEgon,
    /// ASPEED AST2400/AST2500 SPI boot: execute in place from FMC CE0
    /// address 0; the image starts with the ARM vector table and, at
    /// 0x40, the strap block loaded before the CPU is released
    /// (both in `.head.aspeed`).
    AspeedSpi,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FfsAssembly {
    pub platform: fstart_core::Platform,
    pub memory: Vec<fstart_core::MemoryRegion>,
    pub flash: Option<crate::plan::FlashTransport>,
    /// Explicit authenticated-bootstrap ABI bindings, independent of unit names.
    pub bootstrap: Vec<(String, BootstrapRole)>,
    pub stages: fstart_core::StageLayout,
    pub security: fstart_core::SecurityConfig,
    pub payload: Option<fstart_core::PayloadConfig>,
    pub microcode: Option<fstart_core::board::MicrocodeConfig>,
    /// Board-directory files packaged as verified `FileType::Data` assets.
    /// Their names are also the runtime lookup names.
    #[serde(default)]
    pub data_assets: Vec<String>,
    /// Files from outside the board directory, packaged as verified data
    /// assets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_assets: Vec<fstart_core::board::FileAsset>,
    /// Standalone `FSMM` handler image packaged into FFS as `smm.bin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smm: Option<SmmFfsImage>,
    pub full_flash_image: bool,
    pub boot_image_format: BootImageFormat,
    pub boot_hart_id: u32,
    pub build: fstart_core::BoardBuildPolicy,
    /// Firmware version embedded in the signed FFS `Root` (ESRT `fw_version`).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub fw_version: u32,
    /// Rollback security version embedded in the signed FFS `Root`.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub security_version: u64,
    /// Build a self-contained RW slot FFS image with its 512-byte signed `Root`
    /// at byte offset 0.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rw_slot: bool,
    /// Stage unit names omitted from the FFS container (e.g. `["ro"]` for an
    /// RO/A/B board whose RO selector lives in the write-protected bootblock).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omit_stages: Vec<String>,
    /// Optional explicit firmware family string hashed into `Root.image_family`
    /// and `TrustBlock.image_family` instead of the board/variant ID. Keeps
    /// `board --option ab=true` and `board-ab` variant images in one update
    /// family while preserving distinct output filenames.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_family: Option<String>,
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}
/// A standalone `FSMM` image produced by an SMM compilation unit and packed
/// into the FFS as `smm.bin`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmmFfsImage {
    /// Name of the `UnitOutput::SmmImage` compilation unit producing `image`.
    pub unit: String,
    /// Optional AMD TSEG capacity check validated at image assembly time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amd_tseg_check: Option<AmdTsegCheck>,
}

/// AMD TSEG capacity parameters verified when packing `smm.bin` into FFS.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct AmdTsegCheck {
    pub tseg_size: u64,
    pub max_cpus: u16,
}

/// Existing authenticated-image wire roles, not firmware-family identities.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum BootstrapRole {
    Postcar,
    Mainstage,
    Romstage,
}
impl BootstrapRole {
    pub fn wire(self) -> fstart_ffs::root::BootstrapRole {
        match self {
            Self::Postcar => fstart_ffs::root::BootstrapRole::Postcar,
            Self::Mainstage => fstart_ffs::root::BootstrapRole::Mainstage,
            Self::Romstage => fstart_ffs::root::BootstrapRole::Romstage,
        }
    }
}

impl FfsAssembly {
    /// The plan inputs the FFS packs as its payload's files.
    pub const KERNEL: &'static str = "kernel";
    pub const FIRMWARE: &'static str = "firmware";
    pub const FIT: &'static str = "fit";
    /// The device tree a payload with an overriding FDT
    /// (`FdtSource::Override`) is handed; by default the file of that
    /// name in the board directory.
    pub const DTB: &'static str = "dtb";
    pub const INPUTS: &'static [&'static str] =
        &[Self::KERNEL, Self::FIRMWARE, Self::FIT, Self::DTB];

    /// Blob paths emitted by platform Rust are workspace-relative. Convert only
    /// for the legacy assembler's board-relative file API, without inferring policy.
    pub fn resolve_workspace_inputs(
        &mut self,
        root: &std::path::Path,
        board: &std::path::Path,
    ) -> Result<(), String> {
        use std::path::{Component, Path};
        let relative = board
            .strip_prefix(root)
            .map_err(|_| "board outside workspace")?;
        let prefix = "../".repeat(relative.components().count());
        if let Some(fstart_core::board::MicrocodeConfig::Intel(config)) = &mut self.microcode {
            for path in &mut config.files {
                if !Path::new(path.as_str())
                    .components()
                    .all(|c| matches!(c, Component::Normal(_)))
                {
                    return Err("microcode must name a workspace-relative file".into());
                }
                *path = format!("{prefix}{path}")
                    .as_str()
                    .try_into()
                    .map_err(|_| "microcode assembler path too long")?;
            }
        }
        Ok(())
    }

    pub fn config(&self, name: &str) -> Result<fstart_core::BoardConfig, String> {
        use fstart_core::*;
        let mut memory = hvec([]);
        for region in &self.memory {
            memory
                .push(region.clone())
                .map_err(|_| "too many assembly memory regions")?;
        }
        let mut data_assets = heapless::Vec::new();
        for name in &self.data_assets {
            data_assets
                .push(
                    name.as_str()
                        .try_into()
                        .map_err(|_| "data asset name too long")?,
                )
                .map_err(|_| "too many data assets")?;
        }
        let mut file_assets = heapless::Vec::new();
        for asset in &self.file_assets {
            file_assets
                .push(asset.clone())
                .map_err(|_| "too many file assets")?;
        }
        Ok(BoardConfig {
            name: name.try_into().map_err(|_| "board name too long")?,
            platform: self.platform,
            memory: MemoryMap {
                regions: memory,
                flash_layout: self
                    .flash
                    .as_ref()
                    .map(crate::plan::FlashTransport::decode)
                    .transpose()?,
                car: None,
            },
            stages: self.stages.clone(),
            security: self.security.clone(),
            payload: self.payload.clone(),
            microcode: self.microcode.clone(),
            data_assets,
            file_assets,
            full_flash_image: self.full_flash_image,
            // Tables, live CAR and SMM runtime settings are not assembler inputs.
            build: self.build.clone(),
            acpi: None,
            smbios: None,
            smm: None,
            boot_hart_id: self.boot_hart_id,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputFile {
    pub name: String,
    pub default: Option<String>,
    pub capacity: u64,
}

/// An explicit compiler input, snapshotted and content-bound by the executor.
/// Paths are workspace-relative or explicit absolute paths, never discovered.
/// Size bounds/hashes record provenance; they do not authenticate vendor bytes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileBinding {
    pub environment: String,
    pub path: String,
    pub capacity: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompilationUnit {
    pub name: String,
    pub cargo_target: CargoTarget,
    pub target: String,
    /// Features of the selected platform dependency, qualified from Cargo's
    /// actual direct dependency alias by the consumer. They include the
    /// payload launcher `--payload` selected, if the unit boots one.
    pub features: Vec<String>,
    pub build_std: Option<String>,
    pub rustflags: Vec<String>,
    pub release_only: bool,
    pub linker_script: Option<String>,
    pub environment_values: BTreeMap<String, String>,
    pub bindings: Vec<ArtifactBinding>,
    pub file_bindings: Vec<FileBinding>,
    /// Features of the board crate itself, unqualified. A board owns one
    /// binary per stage; these only select library code a unit links that
    /// is not a stage `main`, such as the SMM handler.
    #[serde(default)]
    pub board_features: Vec<String>,
    pub output: UnitOutput,
}

/// How an SMM handler reaches its own statics, which selects its
/// relocation model. The SMM image is copied to SMRAM without
/// absolute-address fixups, so the image builder rejects every
/// load-base-dependent reference either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmmRelocation {
    /// Position independent: lookup tables, jump tables and the
    /// addresses of statics are RIP-relative. For handlers that take
    /// the address of their SMRAM statics in long mode.
    Pie,
    /// Static: only direct relative calls and audited absolute
    /// references, which the 32-bit loader rebases.
    Static,
}

/// The board-library SMM handler unit every x86 platform builds:
/// release-only, no linker script (the SMM image producer links the
/// handler itself), the board's `smm` library feature, and the flag set
/// the retained-relocation audit expects. PLT-style calls
/// (`-Zplt=yes`, also for `memcpy`) resolve to direct ones at link time
/// in either relocation model, so the image never has GOT-indirect
/// calls.
#[derive(Debug, Clone)]
pub struct SmmUnit {
    pub name: String,
    /// The handler's ISA; it selects the target, and the 32-bit target,
    /// which has no prebuilt core, builds `core,alloc`.
    pub platform: fstart_core::Platform,
    /// Features of the platform dependency.
    pub features: Vec<String>,
    pub relocation: SmmRelocation,
    pub environment_values: BTreeMap<String, String>,
    pub image: crate::smm_image::ImageOptions,
}

impl From<SmmUnit> for CompilationUnit {
    fn from(unit: SmmUnit) -> Self {
        let relocation = match unit.relocation {
            SmmRelocation::Pie => "-Crelocation-model=pie",
            SmmRelocation::Static => "-Crelocation-model=static",
        };
        Self {
            name: unit.name,
            cargo_target: CargoTarget::BoardLibrary,
            target: unit.platform.target_triple().into(),
            build_std: (unit.platform == fstart_core::Platform::X86).then(|| "core,alloc".into()),
            features: unit.features,
            release_only: true,
            linker_script: None,
            rustflags: [
                "-Cpanic=abort",
                "-Copt-level=s",
                relocation,
                "-Zplt=yes",
                "-Cno-redzone=yes",
                "-Clinker-plugin-lto=no",
                "-Cembed-bitcode=no",
                "-Zfunction-sections=yes",
                "-Cjump-tables=no",
                "-Zemit-stack-sizes",
            ]
            .map(String::from)
            .to_vec(),
            environment_values: unit.environment_values,
            bindings: vec![],
            file_bindings: vec![],
            // The board's SMM handler module, outside every stage `main`.
            board_features: vec!["smm".into()],
            output: UnitOutput::SmmImage {
                entry_count: unit.image.entry_count,
                stack_size: unit.image.stack_size,
                coreboot_module_args: unit.image.coreboot_module_args,
                coreboot_header: unit.image.coreboot_header,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum CargoTarget {
    BoardBinary,
    BoardLibrary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactBinding {
    pub producer: String,
    pub artifact: String,
    pub environment: String,
}

/// Bounded format operations, not platform identities or arbitrary commands.
// A plan has a handful of units: the size of the variants does not matter.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum UnitOutput {
    Executable {
        expectations: crate::elf::Expectations,
        load_address: u64,
        flat_capacity: u64,
    },
    SmmImage {
        entry_count: u16,
        stack_size: u32,
        coreboot_module_args: bool,
        coreboot_header: bool,
    },
}
impl UnitOutput {
    pub fn artifacts(&self) -> &'static [&'static str] {
        match self {
            Self::Executable { .. } => &["elf", "flat"],
            Self::SmmImage {
                coreboot_header: true,
                ..
            } => &["image", "header"],
            Self::SmmImage { .. } => &["image"],
        }
    }
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}

/// Portable environment identifiers; unlike unit names, neither a leading digit
/// nor a dash is valid. Compiler flag overrides are separate recorded fields.
pub(crate) fn environment_name(value: &str) -> bool {
    value
        .bytes()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_')
        && !matches!(value, "RUSTFLAGS" | "CARGO_ENCODED_RUSTFLAGS" | "PATH")
}

impl BuildPlan {
    /// Fail closed if platform resolution drops or substitutes an explicit input.
    /// Multiple consuming units may bind the same request, but none may replace it.
    pub fn validate_compiler_selections(
        &self,
        selection: &crate::plan::BuildSelection,
    ) -> Result<(), String> {
        selection.validate_compiler_files()?;
        self.order()?;
        for input in &selection.compiler_files {
            let bindings: Vec<_> = self
                .units
                .iter()
                .flat_map(|unit| &unit.file_bindings)
                .filter(|binding| binding.environment == input.environment)
                .collect();
            if bindings.is_empty() || bindings.iter().any(|binding| binding.path != input.path) {
                return Err(format!(
                    "compiler input {} was not bound unchanged by the platform",
                    input.environment
                ));
            }
        }
        Ok(())
    }

    pub fn unit(&self, name: &str) -> Result<&CompilationUnit, String> {
        self.units
            .iter()
            .find(|u| u.name == name)
            .ok_or_else(|| format!("unknown unit {name}"))
    }

    /// Validate the complete bounded graph, including unreachable units, before
    /// any compiler invocation. Order is deterministic and producers precede users.
    pub fn order(&self) -> Result<Vec<&CompilationUnit>, String> {
        if !identifier(&self.payload) {
            return Err("invalid selected payload name".into());
        }
        if self.units.is_empty() || self.units.len() > 32 {
            return Err("plan needs 1..32 compilation units".into());
        }
        let mut names = BTreeSet::new();
        for unit in &self.units {
            if !identifier(&unit.name) || !names.insert(unit.name.as_str()) {
                return Err(format!("invalid or duplicate unit {}", unit.name));
            }
            if unit
                .environment_values
                .iter()
                .any(|(key, value)| !environment_name(key) || value.contains('\0'))
            {
                return Err(format!("invalid compiler environment for {}", unit.name));
            }
            match (&unit.cargo_target, &unit.output) {
                (CargoTarget::BoardBinary, UnitOutput::Executable { flat_capacity, .. })
                    if unit.linker_script.is_some() && *flat_capacity != 0 => {}
                (
                    CargoTarget::BoardLibrary,
                    UnitOutput::SmmImage {
                        entry_count,
                        stack_size,
                        ..
                    },
                ) if *entry_count != 0 && *stack_size != 0 => {}
                _ => {
                    return Err(format!(
                        "incompatible compiler target/output for {}",
                        unit.name
                    ));
                }
            }
            if self
                .images
                .iter()
                .any(|step| matches!(step.operation, ImageOperation::Ffs(_)))
                && matches!(&unit.output,
                UnitOutput::Executable { expectations, .. } if expectations.descriptor.is_none())
            {
                return Err("FFS executable needs its runtime layout descriptor".into());
            }
            let mut bindings = BTreeSet::new();
            for binding in &unit.bindings {
                if !environment_name(&binding.environment)
                    || !bindings.insert(binding.environment.as_str())
                    || unit.environment_values.contains_key(&binding.environment)
                {
                    return Err(format!(
                        "invalid or duplicate binding {}",
                        binding.environment
                    ));
                }
            }
            for binding in &unit.file_bindings {
                if !environment_name(&binding.environment)
                    || !bindings.insert(binding.environment.as_str())
                    || unit.environment_values.contains_key(&binding.environment)
                    || binding.path.is_empty()
                    || binding.path.contains('\0')
                    || binding.capacity == 0
                    || binding
                        .capacity
                        .checked_add(1)
                        .and_then(|size| usize::try_from(size).ok())
                        .is_none()
                {
                    return Err(format!(
                        "invalid or duplicate compiler file {}",
                        binding.environment
                    ));
                }
            }
        }
        for unit in &self.units {
            for binding in &unit.bindings {
                if !self
                    .unit(&binding.producer)?
                    .output
                    .artifacts()
                    .contains(&binding.artifact.as_str())
                {
                    return Err(format!(
                        "unknown artifact {}:{}",
                        binding.producer, binding.artifact
                    ));
                }
            }
        }
        let mut ordered = Vec::new();
        let mut done = BTreeSet::new();
        while ordered.len() < self.units.len() {
            let next = self
                .units
                .iter()
                .find(|unit| {
                    !done.contains(unit.name.as_str())
                        && unit
                            .bindings
                            .iter()
                            .all(|b| done.contains(b.producer.as_str()))
                })
                .ok_or("artifact dependency cycle")?;
            done.insert(next.name.as_str());
            ordered.push(next);
        }
        let mut stages = BTreeSet::new();
        if self.stages.is_empty() {
            return Err("plan has no image stages".into());
        }
        for stage in &self.stages {
            if !stages.insert(stage)
                || !matches!(self.unit(stage)?.output, UnitOutput::Executable { .. })
            {
                return Err(format!("duplicate or non-executable image stage {stage}"));
            }
        }
        // Image steps: bounded and uniquely named, one FFS at most (the
        // runtime configuration, bootstrap and flash contract are its),
        // and a step consumes an FFS step it names that comes before it.
        if self.images.len() > 8 {
            return Err("plan has too many image steps".into());
        }
        let mut image_names = BTreeSet::new();
        let mut ffs_steps = BTreeSet::new();
        for step in &self.images {
            if !identifier(&step.name) || !image_names.insert(step.name.as_str()) {
                return Err(format!("invalid or duplicate image step {}", step.name));
            }
            if let Some(ffs) = step.operation.consumes()
                && !ffs_steps.contains(ffs)
            {
                return Err(format!(
                    "image step {} consumes {ffs}, which is no earlier FFS step",
                    step.name
                ));
            }
            match &step.operation {
                ImageOperation::Ffs(image) if image.platform != self.platform => {
                    return Err(format!(
                        "FFS step {} is for {}, the plan for {}",
                        step.name, image.platform, self.platform
                    ));
                }
                ImageOperation::Ffs(_) if !ffs_steps.is_empty() => {
                    return Err("plan has more than one FFS step".into());
                }
                ImageOperation::Ffs(_) => {
                    ffs_steps.insert(step.name.as_str());
                }
                ImageOperation::X86Flash(image) => image.validate(self)?,
                ImageOperation::X86AbFlash(image) => image.validate(self)?,
                _ => {}
            }
        }
        if let Some(run) = &self.run {
            for artifact in run.media.iter().filter_map(|media| media.artifact()) {
                match artifact {
                    crate::run::RunArtifact::Step(step) if !image_names.contains(step.as_str()) => {
                        return Err(format!("run recipe attaches unknown image step {step}"));
                    }
                    _ => {}
                }
            }
            for name in run.external_inputs() {
                if !identifier(name) || self.inputs.iter().any(|input| input.name == name) {
                    return Err(format!("invalid or duplicate run input {name}"));
                }
            }
        }
        let mut bootstrap = BTreeSet::new();
        // The stage unit's stored bytes are the image the PSP copies; its
        // `.data` may run from a copy elsewhere, as in every noncar image.
        for step in &self.images {
            use crate::amd::assembly::{Firmware, PspFiles};
            let halves: &[_] = match &step.operation {
                ImageOperation::AmdEfs(image) => core::slice::from_ref(image.as_ref()),
                ImageOperation::AmdEfsPair(pair) => {
                    let [lower, upper] = pair.as_ref();
                    let word = |image: &crate::amd::assembly::AmdAssembly| match &image.firmware {
                        Firmware::Packed {
                            files:
                                PspFiles {
                                    generation_word, ..
                                },
                            ..
                        } => *generation_word,
                    };
                    let shared = step.operation.consumes();
                    if word(lower).is_none()
                        || word(upper).is_none()
                        || word(lower) == word(upper)
                        || lower.stage_unit == upper.stage_unit
                        || pair.iter().any(|image| {
                            let Firmware::Packed { reset_offset, .. } = &image.firmware;
                            image.flash_size as usize != fstart_amdfw_format::HALF_SIZE
                                || reset_offset.and_then(|r| r.checked_add(image.reset_size))
                                    != Some(image.flash_size)
                                || image
                                    .ffs
                                    .as_ref()
                                    .is_some_and(|window| Some(window.step.as_str()) != shared)
                        })
                    {
                        return Err("AMD EFS pair needs independently linked 16 MiB boot halves, distinct EFS words and at most one FFS input".into());
                    }
                    pair.as_slice()
                }
                _ => continue,
            };
            for image in halves {
                image.validate()?;
                let unit = self.unit(&image.stage_unit)?;
                let UnitOutput::Executable {
                    expectations,
                    load_address,
                    flat_capacity,
                } = &unit.output
                else {
                    return Err("PSP reset producer is not executable".into());
                };
                if !self.stages.contains(&image.stage_unit)
                    || *load_address != image.reset_destination
                    || *flat_capacity != u64::from(image.reset_size)
                    || !matches!(expectations.architecture, crate::elf::Architecture::X86_64)
                    || !expectations.elf64
                    || !expectations.little_endian
                    || expectations.copy.is_some()
                    || expectations.stored.len() != 1
                    || expectations.stored[0].base != image.reset_destination
                    || expectations.stored[0].size != u64::from(image.reset_size)
                    || expectations.entry
                        != image
                            .reset_destination
                            .checked_add(u64::from(image.reset_size))
                            .and_then(|end| end.checked_sub(16))
                {
                    return Err("PSP reset producer differs from image operation".into());
                }
            }
        }
        for step in &self.images {
            if let ImageOperation::AmdHalvedFlash(image) = &step.operation {
                image.validate(self)?;
            }
        }
        for (name, _) in self.bootstrap() {
            if !self.stages.iter().skip(1).any(|s| s == name) || !bootstrap.insert(name) {
                return Err(format!("unknown or duplicate bootstrap binding {name}"));
            }
        }
        if let Some(update) = &self.update {
            update.validate()?;
            let (ffs_step_name, ffs) = self
                .ffs_step()
                .ok_or("plan with update contract must include an FFS step")?;
            if !ffs.rw_slot {
                return Err(
                    "plan with update contract must set rw_slot = true on its FFS step".into(),
                );
            }
            if ffs.full_flash_image {
                return Err(
                    "plan with update contract must not set full_flash_image = true on its FFS step"
                        .into(),
                );
            }
            if let fstart_core::FirmwareImagePolicy::MemoryMapped { size, .. } =
                ffs.build.firmware_image
                && size != u64::from(update.slot_size)
            {
                return Err(format!(
                    "update contract slot_size ({:#x}) does not match FFS firmware_image size ({size:#x})",
                    update.slot_size
                ));
            }
            for step in &self.images {
                match &step.operation {
                    ImageOperation::X86AbFlash(image) => {
                        if image.ffs != ffs_step_name {
                            return Err(format!(
                                "X86AbFlash step '{}' consumes '{}' instead of RW FFS step '{ffs_step_name}'",
                                step.name, image.ffs
                            ));
                        }
                        let expected_ab =
                            matches!(image.slot_layout, crate::capsule::AbSlotLayout::RoAB { .. });
                        if update.slot_size != image.slot_layout.rw_slot_size()
                            || update.ab != expected_ab
                        {
                            return Err(format!(
                                "update contract (slot_size={:#x}, ab={}) does not match X86AbFlash step '{}' (slot_size={:#x}, ab={expected_ab})",
                                update.slot_size,
                                update.ab,
                                step.name,
                                image.slot_layout.rw_slot_size(),
                            ));
                        }
                    }
                    ImageOperation::AmdHalvedFlash(image) => {
                        if let Some(ab) = image.compose.ab {
                            if image.ffs != ffs_step_name {
                                return Err(format!(
                                    "AmdHalvedFlash A/B step '{}' consumes '{}' instead of RW FFS step '{ffs_step_name}'",
                                    step.name, image.ffs
                                ));
                            }
                            let expected_ab =
                                matches!(ab, crate::capsule::AbSlotLayout::RoAB { .. });
                            if update.slot_size != ab.rw_slot_size() || update.ab != expected_ab {
                                return Err(format!(
                                    "update contract (slot_size={:#x}, ab={}) does not match AmdHalvedFlash step '{}' (slot_size={:#x}, ab={expected_ab})",
                                    update.slot_size,
                                    update.ab,
                                    step.name,
                                    ab.rw_slot_size(),
                                ));
                            }
                        }
                    }
                    ImageOperation::AmdEfs(image) => {
                        if let Some(ab) = image.ab {
                            let consumed =
                                image.ffs.as_ref().map(|w| w.step.as_str()).ok_or_else(|| {
                                    format!(
                                        "AmdEfs A/B step '{}' must name an RW FFS step",
                                        step.name
                                    )
                                })?;
                            if consumed != ffs_step_name {
                                return Err(format!(
                                    "AmdEfs A/B step '{}' consumes '{consumed}' instead of RW FFS step '{ffs_step_name}'",
                                    step.name
                                ));
                            }
                            let expected_ab =
                                matches!(ab, crate::capsule::AbSlotLayout::RoAB { .. });
                            if update.slot_size != ab.rw_slot_size() || update.ab != expected_ab {
                                return Err(format!(
                                    "update contract (slot_size={:#x}, ab={}) does not match AmdEfs step '{}' (slot_size={:#x}, ab={expected_ab})",
                                    update.slot_size,
                                    update.ab,
                                    step.name,
                                    ab.rw_slot_size(),
                                ));
                            }
                        }
                    }
                    _ => {}
                }
            }
        } else {
            for step in &self.images {
                match &step.operation {
                    ImageOperation::AmdHalvedFlash(image) if image.compose.ab.is_some() => {
                        return Err(format!(
                            "AmdHalvedFlash A/B step '{}' requires BuildPlan::update",
                            step.name
                        ));
                    }
                    ImageOperation::AmdEfs(image) if image.ab.is_some() => {
                        return Err(format!(
                            "AmdEfs A/B step '{}' requires BuildPlan::update",
                            step.name
                        ));
                    }
                    _ => {}
                }
            }
        }
        self.validate_input_bindings()?;
        Ok(ordered)
    }

    /// External files a caller may bind by name (`--input NAME=PATH`):
    /// each one an input of an image step the plan has.
    pub fn validate_input_bindings(&self) -> Result<(), String> {
        let mut inputs = BTreeSet::new();
        for input in &self.inputs {
            if !identifier(&input.name) || !inputs.insert(input.name.as_str()) {
                return Err(format!(
                    "unknown or duplicate payload input binding {}",
                    input.name
                ));
            }
            if !self
                .images
                .iter()
                .any(|step| step.operation.inputs().contains(&input.name.as_str()))
            {
                return Err(format!("no image step consumes input {}", input.name));
            }
            Span {
                base: 0,
                size: input.capacity,
            }
            .end()?;
        }
        Ok(())
    }

    /// The same dependency closure is used for build, check and editor views.
    /// The selected unit itself is checked/analyzed; every prerequisite is built.
    pub fn selection(&self, name: &str) -> Result<Vec<&CompilationUnit>, String> {
        self.unit(name)?;
        let ordered = self.order()?;
        let mut needed = BTreeSet::from([name]);
        for unit in ordered.iter().rev() {
            if needed.contains(unit.name.as_str()) {
                needed.extend(unit.bindings.iter().map(|b| b.producer.as_str()));
            }
        }
        Ok(ordered
            .into_iter()
            .filter(|u| needed.contains(u.name.as_str()))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::FfsAssembly as Assembly;
    use super::*;
    fn unit(name: &str, dependencies: &[&str]) -> CompilationUnit {
        CompilationUnit {
            name: name.into(),
            cargo_target: CargoTarget::BoardLibrary,
            target: "independent-target".into(),
            features: vec![],
            build_std: None,
            rustflags: vec![],
            release_only: false,
            linker_script: None,
            environment_values: BTreeMap::new(),
            file_bindings: vec![],
            board_features: vec![],
            bindings: dependencies
                .iter()
                .map(|name| ArtifactBinding {
                    producer: (*name).into(),
                    artifact: "image".into(),
                    environment: format!("INPUT_{}", name.replace('-', "_")),
                })
                .collect(),
            output: UnitOutput::SmmImage {
                entry_count: 1,
                stack_size: 1024,
                coreboot_module_args: false,
                coreboot_header: false,
            },
        }
    }
    fn fixture() -> BuildPlan {
        use fstart_core::*;
        let span = Span {
            base: 0x1000,
            size: 0x1000,
        };
        let mut launch = unit("launch", &["render-cache"]);
        launch.cargo_target = CargoTarget::BoardBinary;
        launch.target = "aarch64-unknown-none".into();
        launch.build_std = Some("core,alloc".into());
        launch.linker_script = Some("ENTRY(_start)".into());
        launch.output = UnitOutput::Executable {
            expectations: crate::elf::Expectations {
                architecture: crate::elf::Architecture::Aarch64,
                elf64: true,
                little_endian: true,
                stored: vec![span],
                runtime: vec![span],
                identity_mapping: true,
                entry: Some(span.base),
                copy: None,
                descriptor: Some(crate::elf::Descriptor {
                    section: ".layout".into(),
                    start_symbol: "begin".into(),
                    end_symbol: "end".into(),
                    bytes: vec![],
                    reservation: span,
                }),
                stored_flags: None,
                symbols: BTreeMap::new(),
            },
            load_address: span.base,
            flat_capacity: span.size,
        };
        BuildPlan {
            options: Default::default(),
            update: None,
            ab_supported: false,
            payload: "halt".into(),
            platform: Platform::Aarch64,
            units: vec![
                launch,
                unit("render-cache", &["seed"]),
                unit("seed", &[]),
                unit("spare", &[]),
            ],
            stages: vec!["launch".into()],
            inputs: vec![],
            run: None,
            images: vec![
                FfsAssembly {
                    platform: Platform::Aarch64,
                    memory: vec![],
                    flash: None,
                    bootstrap: vec![],
                    stages: StageLayout::MultiStage(hvec([])),
                    security: default_security_config(),
                    payload: None,
                    microcode: None,
                    data_assets: vec![],
                    file_assets: vec![],
                    smm: None,
                    full_flash_image: false,
                    boot_image_format: BootImageFormat::None,
                    boot_hart_id: 0,
                    build: BoardBuildPolicy::default(),
                    fw_version: 0,
                    security_version: 0,
                    rw_slot: false,
                    omit_stages: vec![],
                    image_family: None,
                }
                .into(),
            ],
        }
    }

    #[test]
    fn image_steps_name_an_earlier_ffs_and_inputs_have_a_consumer() {
        use crate::run::{RunArtifact, RunMedia, RunRecipe};
        let mut plan = fixture();
        plan.order().unwrap();
        let ffs = plan.images[0].clone();
        // A second FFS would make the runtime configuration ambiguous.
        plan.images.push(ImageStep {
            name: "other".into(),
            ..ffs.clone()
        });
        assert!(plan.order().unwrap_err().contains("more than one FFS"));
        plan.images.truncate(1);
        plan.platform = fstart_core::Platform::Riscv64;
        assert!(plan.order().unwrap_err().contains("is for"));
        plan.platform = fstart_core::Platform::Aarch64;

        plan.inputs.push(InputFile {
            name: "calibration".into(),
            default: None,
            capacity: 0x1000,
        });
        assert!(
            plan.order()
                .unwrap_err()
                .contains("no image step consumes input calibration")
        );
        plan.inputs[0].name = FfsAssembly::KERNEL.into();
        plan.order().unwrap();

        let mut run = RunRecipe {
            qemu: "qemu-system-aarch64".into(),
            machine: "virt".into(),
            cpu: None,
            accel_kvm: false,
            memory: None,
            smp: None,
            nographic: true,
            media: vec![RunMedia::Bios {
                artifact: RunArtifact::Step("flash".into()),
            }],
            devices: vec![],
            args: vec![],
            disk: None,
            tpm: None,
            tests: vec![],
        };
        plan.run = Some(run.clone());
        assert!(
            plan.order()
                .unwrap_err()
                .contains("unknown image step flash")
        );
        run.media = vec![RunMedia::ExternalPflash {
            name: FfsAssembly::KERNEL.into(),
            unit: 0,
            size: 0x1000,
        }];
        plan.run = Some(run);
        assert!(plan.order().unwrap_err().contains("duplicate run input"));
        plan.run = None;

        // A consumer names the FFS step it reads, which must come first.
        let flash = ImageStep::new(
            "flash",
            ImageOperation::X86Flash(Box::new(crate::x86_flash::X86FlashAssembly {
                ffs: ImageStep::FFS.into(),
                stage_unit: "launch".into(),
                size: 0x100_0000,
                ffs_offset: 0x10_0000,
            })),
        );
        plan.images = vec![flash.clone(), ffs];
        assert!(plan.order().unwrap_err().contains("no earlier FFS step"));
        plan.images.reverse();
        // An x86 flash needs an x86 plan, and so does its FFS.
        assert!(plan.order().unwrap_err().contains("x86 plan"));
    }

    #[test]
    fn compiler_only_contract_cannot_launder_a_missing_ffs_descriptor() {
        let mut plan = fixture();
        let UnitOutput::Executable { expectations, .. } = &mut plan.units[0].output else {
            unreachable!()
        };
        expectations.descriptor = None;
        assert!(
            plan.order()
                .unwrap_err()
                .contains("runtime layout descriptor")
        );
        plan.images = vec![];
        plan.order().unwrap();
        assert!(plan.config("test").is_err());
        assert!(plan.bootstrap().is_empty());
    }

    #[test]
    fn shuffled_non_family_names_select_only_their_transitive_producers() {
        let plan = fixture();
        let names = |units: Vec<&CompilationUnit>| {
            units
                .into_iter()
                .map(|u| u.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(plan.order().unwrap()),
            ["seed", "render-cache", "launch", "spare"]
        );
        assert_eq!(
            names(plan.selection("launch").unwrap()),
            ["seed", "render-cache", "launch"]
        );
        assert_eq!(names(plan.selection("seed").unwrap()), ["seed"]);
        assert_eq!(names(plan.selection("spare").unwrap()), ["spare"]);
        assert_ne!(
            plan.unit("seed").unwrap().target,
            plan.unit("launch").unwrap().target
        );
        assert_ne!(
            plan.unit("seed").unwrap().build_std,
            plan.unit("launch").unwrap().build_std
        );
        assert!(plan.selection("ramstage").is_err());
    }

    #[test]
    fn bindings_inputs_and_cfg_values_are_checked_before_commands() {
        let mut plan = fixture();
        let duplicate = plan.units[0].bindings[0].clone();
        plan.units[0].bindings.push(duplicate);
        assert!(plan.order().unwrap_err().contains("duplicate binding"));
        let mut plan = fixture();
        plan.units[0].bindings[0].artifact = "nonexistent".into();
        assert!(plan.order().unwrap_err().contains("unknown artifact"));
        for invalid in ["1INPUT", "INPUT-NAME", "RUSTFLAGS"] {
            let mut plan = fixture();
            plan.units[0].bindings[0].environment = invalid.into();
            assert!(plan.order().is_err());
        }
        let input = || InputFile {
            name: "kernel".into(),
            default: None,
            capacity: 4096,
        };
        let mut plan = fixture();
        plan.inputs = vec![input(), input()];
        assert!(
            plan.order()
                .unwrap_err()
                .contains("duplicate payload input")
        );
        plan.inputs = vec![InputFile {
            name: "../escape".into(),
            ..input()
        }];
        assert!(plan.order().is_err());
    }

    #[test]
    fn compiler_file_names_paths_and_bounds_share_the_binding_namespace() {
        let file = || FileBinding {
            environment: "FSTART_BYTES".into(),
            path: "input.bin".into(),
            capacity: 9600,
        };
        let mut plan = fixture();
        plan.units[0].file_bindings.push(file());
        plan.order().unwrap();
        plan.units[0].file_bindings.push(file());
        assert!(plan.order().is_err());
        let mut plan = fixture();
        let mut collision = file();
        collision.environment = plan.units[0].bindings[0].environment.clone();
        plan.units[0].file_bindings.push(collision);
        assert!(plan.order().is_err());
        let mut plan = fixture();
        plan.units[0]
            .environment_values
            .insert("FSTART_BYTES".into(), "scalar".into());
        plan.units[0].file_bindings.push(file());
        assert!(plan.order().is_err());
        for (environment, path, capacity) in [
            ("RUSTFLAGS", "input", 1),
            ("1FILE", "input", 1),
            ("FILE", "", 1),
            ("FILE", "bad\0path", 1),
            ("FILE", "input", 0),
            ("FILE", "input", u64::MAX),
        ] {
            let mut plan = fixture();
            plan.units[0].file_bindings.push(FileBinding {
                environment: environment.into(),
                path: path.into(),
                capacity,
            });
            assert!(plan.order().is_err());
        }
    }

    #[test]
    fn explicit_file_requests_must_be_bound_without_substitution() {
        use crate::plan::{BuildSelection, CompilerFileSelection};
        let selected = BuildSelection {
            compiler_files: vec![
                CompilerFileSelection::parse("FSTART_BYTES=exact source.bin").unwrap(),
            ],
            ..Default::default()
        };
        let mut plan = fixture();
        assert!(plan.validate_compiler_selections(&selected).is_err());
        let binding = || FileBinding {
            environment: "FSTART_BYTES".into(),
            path: "exact source.bin".into(),
            capacity: 9600,
        };
        plan.units[0].file_bindings.push(binding());
        plan.validate_compiler_selections(&selected).unwrap();
        plan.units[1].file_bindings.push(binding());
        plan.validate_compiler_selections(&selected).unwrap();
        plan.units[1].file_bindings[0].path = "alternate.bin".into();
        assert!(plan.validate_compiler_selections(&selected).is_err());
        let mut duplicate = selected.clone();
        duplicate.compiler_files.extend(selected.compiler_files);
        assert!(plan.validate_compiler_selections(&duplicate).is_err());
    }

    // Graph failures occur before image-stage validation; no firmware fixture is
    // needed to prove missing, duplicate and cyclic producer rejection.
    #[test]
    fn dependency_failures_are_rejected_before_execution() {
        use fstart_core::*;
        let assembly = Assembly {
            platform: Platform::X86_64,
            memory: vec![],
            flash: None,
            bootstrap: vec![],
            stages: StageLayout::MultiStage(hvec([])),
            security: default_security_config(),
            payload: None,
            microcode: None,
            data_assets: vec![],
            file_assets: vec![],
            smm: None,
            full_flash_image: false,
            boot_image_format: BootImageFormat::None,
            boot_hart_id: 0,
            build: BoardBuildPolicy::default(),
            fw_version: 0,
            security_version: 0,
            rw_slot: false,
            omit_stages: vec![],
            image_family: None,
        };
        let plan = |units| BuildPlan {
            options: Default::default(),
            update: None,
            ab_supported: false,
            payload: "halt".into(),
            platform: Platform::X86_64,
            units,
            stages: vec![],
            images: vec![assembly.clone().into()],
            run: None,
            inputs: vec![],
        };
        assert!(
            plan(vec![unit("a", &["missing"])])
                .order()
                .unwrap_err()
                .contains("unknown unit")
        );
        assert!(
            plan(vec![unit("a", &[]), unit("a", &[])])
                .order()
                .unwrap_err()
                .contains("duplicate unit")
        );
        assert!(
            plan(vec![unit("a", &["b"]), unit("b", &["a"])])
                .order()
                .unwrap_err()
                .contains("cycle")
        );
    }

    #[test]
    fn firmware_update_contract_validation_and_guid_formatting() {
        let mut plan = fixture();
        let valid = FirmwareUpdateContract {
            firmware_guid: crate::capsule::EFI_FMP_CAPSULE_GUID,
            slot_size: 0x0010_0000,
            ab: true,
            lowest_supported_version: 1,
            rmap_region: "RW_SLOT".into(),
            capsule_trust_provisioned: true,
        };
        assert_eq!(valid.guid_string(), "6DCBD5ED-E82D-4C44-BDA1-7194199AD92A");

        // Rejects update contract when FFS step is not rw_slot.
        plan.update = Some(valid.clone());
        assert!(plan.order().unwrap_err().contains("rw_slot = true"));

        // Rejects full_flash_image = true even if rw_slot = true.
        {
            let ImageOperation::Ffs(ffs) = &mut plan.images[0].operation else {
                unreachable!()
            };
            ffs.rw_slot = true;
            ffs.full_flash_image = true;
        }
        assert!(plan.order().unwrap_err().contains("full_flash_image"));

        // Rejects firmware_image.size mismatch against slot_size.
        {
            let ImageOperation::Ffs(ffs) = &mut plan.images[0].operation else {
                unreachable!()
            };
            ffs.full_flash_image = false;
            ffs.build.firmware_image =
                fstart_core::FirmwareImagePolicy::memory_mapped(0xff80_0000, 0x0020_0000);
        }
        assert!(
            plan.order()
                .unwrap_err()
                .contains("does not match FFS firmware_image size")
        );

        // Accepts once FFS step is bare rw_slot and matches slot_size.
        {
            let ImageOperation::Ffs(ffs) = &mut plan.images[0].operation else {
                unreachable!()
            };
            ffs.build.firmware_image = fstart_core::FirmwareImagePolicy::memory_mapped(
                0xff80_0000,
                u64::from(valid.slot_size),
            );
        }
        plan.order().unwrap();

        // Rejects nil GUID, unaligned/oversized slot_size, and non-RW_SLOT rmap_region.
        let mut bad_guid = valid.clone();
        bad_guid.firmware_guid = [0; 16];
        assert!(bad_guid.validate().unwrap_err().contains("non-zero"));

        let mut bad_size = valid.clone();
        bad_size.slot_size = 0x1001;
        assert!(bad_size.validate().unwrap_err().contains("multiple"));

        let mut huge_size = valid.clone();
        huge_size.slot_size = MAX_UPDATE_SLOT_SIZE + 0x1000;
        assert!(huge_size.validate().unwrap_err().contains("at most"));

        let mut bad_region = valid;
        bad_region.rmap_region = "OTHER_REGION".into();
        assert!(bad_region.validate().unwrap_err().contains("RW_SLOT"));
    }
}
