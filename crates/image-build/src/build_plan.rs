//! Concrete host execution contract. Platforms choose policy before emitting it.
//! This is transport, not a board-authored workflow or hardware lifecycle DSL.
use crate::plan::{PlanError, Span};
use crate::slots::{SlotBoot, SlotLayoutKind, SlotPlan, SlotSupport};
use fstart_core::PayloadKind;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildPlan {
    pub payload: String,
    /// Usable space before a layout is chosen. Also carried by compiler-free bundles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slots: Option<SlotPlan>,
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
    /// the artefact of the FFS step it names in its window, if any. Or two,
    /// the 16 MiB halves of a flash for two SoCs, lower half first.
    AmdEfs(Vec<crate::amd::assembly::AmdAssembly>),
    /// An x86 flash mapped below 4 GiB: the artefact of the FFS step it
    /// names at its offset and the linked stage's flash segments.
    X86Flash(Box<crate::x86_flash::X86FlashAssembly>),
    /// A non-x86 XIP flash image (ASPEED BMC or QEMU banked/pflash): the
    /// artefact of the FFS step it names and, when two-bank, the initial stage.
    XipFlash(Box<crate::xip_flash::XipFlashAssembly>),
    /// The flash of an Altra machine with the stage as its BL33.
    AmpereFlash(crate::ampere::AmpereFlash),
}

impl ImageOperation {
    /// The earlier FFS step whose artefact the operation consumes.
    pub fn consumes(&self) -> Option<&str> {
        match self {
            Self::Ffs(_) | Self::AmpereFlash(_) => None,
            Self::AmdEfs(halves) => halves
                .iter()
                .find_map(|image| image.ffs.as_ref())
                .map(|window| window.step.as_str()),
            Self::X86Flash(image) => Some(&image.ffs),
            Self::XipFlash(image) => Some(&image.ffs),
        }
    }

    /// The names of the plan inputs (`--input NAME=PATH`) the operation
    /// can consume.
    pub fn inputs(&self) -> &'static [&'static str] {
        match self {
            Self::Ffs(_) => FfsAssembly::INPUTS,
            Self::AmpereFlash(_) => crate::ampere::AmpereFlash::INPUTS,
            Self::AmdEfs(_) | Self::X86Flash(_) | Self::XipFlash(_) => &[],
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
    /// Place the same linked units in a native or bundled flash image. Only
    /// a plain plan carries the space and reset bindings for a new placement.
    pub fn place(mut self, kind: SlotLayoutKind) -> Result<Self, PlanError> {
        use crate::run::{RunArtifact, RunMedia};
        use crate::x86_flash::X86FlashKind;
        if kind != SlotLayoutKind::Plain
            && let Some(slots) = self.slots.take()
        {
            self.check_layout(SlotLayoutKind::Plain)?;
            let split = slots.split(kind)?;
            let [first, flash] = self.images.as_mut_slice() else {
                return Err("slots require a filesystem and its flash image".into());
            };
            let ImageOperation::Ffs(ffs) = &mut first.operation else {
                return Err("slots require a filesystem".into());
            };
            let base = slots.flash.base + split.ro_offset;
            let capacity = match (&mut flash.operation, slots.boot) {
                (ImageOperation::X86Flash(op), SlotBoot::Prolog { prolog, end }) => {
                    let X86FlashKind::PrologBody {
                        size,
                        ffs_offset,
                        config,
                        ..
                    } = &mut op.kind
                    else {
                        return Err("a mapped slot needs a split reset stage".into());
                    };
                    if !(slots.area.end()?..=slots.flash.end()?).contains(&end) {
                        return Err("invalid firmware mapping above slots".into());
                    }
                    *size = slots.flash.size;
                    *ffs_offset = split.ro_offset;
                    config.prolog = prolog;
                    config.region_size = split.region_size;
                    config.slot_layout = split.slot_layout;
                    end - base
                }
                (ImageOperation::XipFlash(op), SlotBoot::Banked) => {
                    if op.flash != slots.flash || op.firmware != slots.area || slots.flash.base != 0
                    {
                        return Err("banked reset bindings disagree with flash".into());
                    }
                    op.slots = split.slot_layout;
                    op.firmware = Span {
                        base,
                        size: split.region_size,
                    };
                    ffs.bootstrap = vec![(op.stage_unit.clone(), BootstrapRole::Mainstage)];
                    split.region_size
                }
                (ImageOperation::AmdEfs(halves), SlotBoot::External(stages)) => {
                    let offset =
                        u32::try_from(split.ro_offset).map_err(|_| "RO offset exceeds u32")?;
                    let size =
                        u32::try_from(split.region_size).map_err(|_| "RO size exceeds u32")?;
                    for half in halves {
                        let window = half.ffs.as_mut().ok_or("flash half has no filesystem")?;
                        window.offset = offset;
                        window.size = size;
                        half.slots = split.slot_layout;
                    }
                    ffs.bootstrap = stages
                        .iter()
                        .map(|stage| (stage.name.clone(), BootstrapRole::Mainstage))
                        .collect();
                    ffs.stages = stages;
                    split.region_size
                }
                _ => return Err("slot reset bindings do not match the flash image".into()),
            };
            ffs.build.firmware_image =
                fstart_core::FirmwareImagePolicy::memory_mapped(base, capacity);
            // Input limits describe the decompressed load windows. Only the
            // packed, signed FFS has to fit in each flash copy.
            // Slot marks must survive a reset. Attach the placed image as writable flash.
            for medium in self.run.iter_mut().flat_map(|run| &mut run.media) {
                if let RunMedia::Bios { artifact } = medium
                    && matches!(artifact, RunArtifact::Step(name) if *name == flash.name)
                {
                    *medium = RunMedia::Pflash {
                        artifact: artifact.clone(),
                        unit: 0,
                        size: slots.flash.size,
                        readonly: false,
                    };
                }
            }
        }
        self.check_layout(kind)?;
        self.validate()?;
        Ok(self)
    }

    /// Static capability for the assembler. Only a verified lock and an open
    /// writer at boot can grant actual installation authority.
    pub fn slot_support(&self) -> SlotSupport {
        use crate::x86_flash::X86FlashKind;
        if self.slots.is_none() && self.slot_layout().is_none() {
            return SlotSupport::Unavailable;
        }
        match self.images.last().map(|s| &s.operation) {
            Some(ImageOperation::XipFlash(_)) => SlotSupport::FactoryOnly,
            Some(ImageOperation::AmdEfs(_)) => SlotSupport::ConfirmOnly,
            Some(ImageOperation::X86Flash(op)) => match &op.kind {
                X86FlashKind::PrologBody { support, .. } => *support,
                _ => SlotSupport::Unavailable,
            },
            _ => SlotSupport::Unavailable,
        }
    }

    /// Slot geometry used for both capsule assembly and boot verification.
    pub fn slot_layout(&self) -> Option<fstart_ffs::slot_state::SlotLayout> {
        self.images.iter().find_map(|step| match &step.operation {
            ImageOperation::X86Flash(op) => op.prolog_body()?.slot_layout,
            ImageOperation::AmdEfs(halves) => halves.first()?.slots,
            ImageOperation::XipFlash(op) => op.slots,
            _ => None,
        })
    }

    /// Reject a layout request that an image producer ignored. In particular,
    /// a bare FFS build without the vendor files is not a slotted flash.
    pub fn check_layout(&self, requested: SlotLayoutKind) -> Result<(), PlanError> {
        let actual = self
            .slot_layout()
            .map_or(SlotLayoutKind::Plain, SlotLayoutKind::from);
        if actual != requested {
            return Err(PlanError::unsupported_option(format!(
                "requested {}, but the plan produces {}. A slot layout requires a supported reset path and a complete flash image, including any required vendor files",
                requested.name(),
                actual.name()
            )));
        }
        Ok(())
    }

    /// Physical flash layout declared by the plan's x86 flash step, if any.
    pub fn flash_layout(&self) -> Option<&crate::plan::FlashTransport> {
        self.images.iter().find_map(|step| match &step.operation {
            ImageOperation::X86Flash(op) => op.intel_layout(),
            _ => None,
        })
    }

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

    /// The variable-store byte range of the plan's flash image, if it declares one.
    pub fn nvram_range(&self) -> Option<std::ops::Range<usize>> {
        let region = match self.images.last().map(|step| &step.operation) {
            Some(ImageOperation::AmdEfs(halves)) => halves.first()?.nvram?,
            _ => return None,
        };
        let start = usize::try_from(region.offset).ok()?;
        let end = usize::try_from(region.offset.checked_add(region.size)?).ok()?;
        Some(start..end)
    }

    /// Byte range of the named mutable-region prefix at the start of an
    /// Intel descriptor-mode BIOS region.
    pub fn mutable_flash_prefix(&self, names: &[&str]) -> Result<std::ops::Range<usize>, String> {
        let ffs = self.ffs_assembly()?;
        let fstart_core::FlashLayout::IntelIfd(layout) = self
            .flash_layout()
            .ok_or("missing flash layout")?
            .decode()?
        else {
            return Err("expected descriptor-mode flash".into());
        };
        let bios = layout.bios_region().ok_or("missing BIOS region")?;
        let regions = ffs
            .build
            .mutable_regions
            .get(..names.len())
            .ok_or("missing mutable regions")?;
        if !regions
            .iter()
            .map(|r| r.name.as_str())
            .eq(names.iter().copied())
        {
            return Err(format!("expected BIOS prefix {names:?}"));
        }
        let size = fstart_core::board::mutable_prefix_size(regions, bios.offset)?;
        if size > bios.size {
            return Err("mutable prefix exceeds BIOS region".into());
        }
        let start = usize::try_from(bios.offset).map_err(|_| "BIOS offset overflow")?;
        let end = bios
            .offset
            .checked_add(size)
            .and_then(|e| usize::try_from(e).ok())
            .ok_or("mutable prefix overflow")?;
        Ok(start..end)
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
    /// address 0; the image starts with the ARM vector table and, on
    /// the AST2500, at 0x40 the strap block loaded before the CPU is
    /// released (both in `.head.aspeed`).
    AspeedSpi,
}

/// Byte alignment required for a flat, read-only FFS entry's stored data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileAlignment {
    pub file: String,
    pub alignment: usize,
}

fn default_compression() -> fstart_core::Compression {
    fstart_core::Compression::None
}

/// One stage binary as the FFS assembler sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FfsStage {
    pub name: String,
    pub load_addr: u64,
    #[serde(default = "default_compression")]
    pub compression: fstart_core::Compression,
    /// The stage reaches memory by other means (an AMD PSP copies it from
    /// its own flash region), so the FFS carries no copy of it.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub external: bool,
    /// Execute in place from the top of the firmware window (x86 bootblock).
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub xip: bool,
    /// Name of the next stage this stage loads from the FFS, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_next_stage: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FfsAssembly {
    pub platform: fstart_core::Platform,
    /// Explicit authenticated-bootstrap ABI bindings, independent of unit names.
    pub bootstrap: Vec<(String, BootstrapRole)>,
    pub stages: Vec<FfsStage>,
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
    /// Per-file alignment requirements enforced by the FFS builder (for
    /// example, 4 KiB alignment for a stage entry mapped via an XIP alias).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_alignments: Vec<FileAlignment>,
    /// Standalone `FSMM` handler image packaged into FFS as `smm.bin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smm: Option<SmmFfsImage>,
    /// Vendor silicon initialization placed at its linked addresses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fsp: Option<FspImage>,
    pub boot_image_format: BootImageFormat,
    pub build: fstart_core::BoardBuildPolicy,
}
/// What identifies one FSP component build ([`fstart_fsp::Identity`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FspComponent {
    pub image_id: [u8; 8],
    pub image_revision: u32,
    pub extended_image_revision: u16,
}

/// An FSP component placed at a linked address in the flash image.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlacedFspComponent {
    #[serde(flatten)]
    pub build: FspComponent,
    pub base: u64,
}

/// A combined Intel FSP image. FSP-T is only packed if it is used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FspImage {
    /// Its path: in the workspace ([`Self::PUBLIC`]), or in the blob
    /// directory ([`crate::files::BLOBS_DIR`]) if the user supplies it.
    pub path: String,
    /// FSP-T and where the bootblock was linked to find it, if that sets up
    /// cache-as-RAM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp_ram: Option<PlacedFspComponent>,
    /// FSP-M (slot-local, rebased per destination FFS).
    pub memory: FspComponent,
    /// FSP-S (slot-local, rebased per destination FFS).
    pub silicon: FspComponent,
}

impl FspImage {
    /// Intel's public FSP repository, whose license lets a bundle ship them.
    pub const PUBLIC: &'static str = "3rdparty/fsp";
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BootstrapRole {
    First,
    Postcar,
    Mainstage,
}
impl BootstrapRole {
    pub fn wire(self) -> fstart_ffs::root::BootstrapRole {
        match self {
            Self::First => fstart_ffs::root::BootstrapRole::First,
            Self::Postcar => fstart_ffs::root::BootstrapRole::Postcar,
            Self::Mainstage => fstart_ffs::root::BootstrapRole::Mainstage,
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

/// One stage `main` of the board, linked with a platform's script. It gets
/// the compact software SHA backends: many of these CPUs have no SHA or
/// AVX2 instructions.
#[derive(Debug)]
pub struct StageUnit {
    pub name: String,
    pub platform: fstart_core::Platform,
    /// Features of the platform dependency.
    pub features: Vec<String>,
    /// Code generation flags of the platform's link model.
    pub codegen: &'static [&'static str],
    pub linker_script: String,
    pub output: UnitOutput,
}

impl From<StageUnit> for CompilationUnit {
    fn from(unit: StageUnit) -> Self {
        let sha = [
            "--cfg",
            "sha1_backend=\"soft\"",
            "--cfg",
            "sha2_backend=\"soft\"",
            "--cfg",
            "sha2_backend_soft=\"compact\"",
        ];
        Self {
            name: unit.name,
            cargo_target: CargoTarget::BoardBinary,
            target: unit.platform.target_triple().into(),
            features: unit.features,
            build_std: Some("core,alloc".into()),
            rustflags: (["-Zub-checks=no"].iter())
                .chain(unit.codegen)
                .chain(&sha)
                .map(|&flag| flag.into())
                .collect(),
            release_only: false,
            linker_script: Some(unit.linker_script),
            environment_values: BTreeMap::new(),
            bindings: vec![],
            file_bindings: vec![],
            board_features: vec![],
            output: unit.output,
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
#[expect(
    clippy::large_enum_variant,
    reason = "a handful per build; boxing buys nothing"
)]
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
        self.validate()?;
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

    /// Validate the complete bounded graph, including unreachable units,
    /// before any compiler invocation.
    pub fn validate(&self) -> Result<(), String> {
        if !identifier(&self.payload) {
            return Err("invalid selected payload name".into());
        }
        self.validate_units()?;
        self.unit_order()?;
        self.validate_stages()?;
        self.validate_images()?;
        self.validate_run()?;
        self.validate_amd_efs()?;
        self.validate_bootstrap()?;
        self.validate_input_bindings()
    }

    /// The units of a valid plan in a deterministic order, producers before
    /// their users.
    pub fn order(&self) -> Result<Vec<&CompilationUnit>, String> {
        self.validate()?;
        self.unit_order()
    }

    /// Unit names, targets and environments are well formed, and every
    /// artifact binding names an artifact.
    fn validate_units(&self) -> Result<(), String> {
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
        Ok(())
    }

    /// Producers before their users; an error if bindings form a cycle.
    fn unit_order(&self) -> Result<Vec<&CompilationUnit>, String> {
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
        Ok(ordered)
    }

    /// The image stages are distinct executables.
    fn validate_stages(&self) -> Result<(), String> {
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
        Ok(())
    }

    /// Image steps: bounded and uniquely named, one FFS at most (the runtime
    /// configuration, bootstrap and flash contract are its), and a step
    /// consumes an FFS step it names that comes before it.
    fn validate_images(&self) -> Result<(), String> {
        if self.images.len() > 8 {
            return Err("plan has too many image steps".into());
        }
        let mut image_names = BTreeSet::new();
        let mut ffs_steps = BTreeSet::new();
        let mut flash_steps = 0usize;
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
                ImageOperation::Ffs(image) => {
                    match image.stages.as_slice() {
                        [mono] if mono.external => {
                            if mono.compression != fstart_core::Compression::None
                                || mono.xip
                                || mono.load_next_stage.is_some()
                            {
                                return Err(
                                    "external FFS stage cannot set compression, xip, or load_next_stage"
                                        .into(),
                                );
                            }
                        }
                        [mono] => {
                            if self.stages.as_slice() != [mono.name.as_str()] {
                                return Err(format!(
                                    "FFS monolithic stage '{}' does not match plan stages {:?}",
                                    mono.name, self.stages
                                ));
                            }
                            if mono.xip || mono.load_next_stage.is_some() {
                                return Err(
                                    "monolithic FFS stage cannot set xip or load_next_stage".into(),
                                );
                            }
                        }
                        stages => {
                            if !stages
                                .iter()
                                .map(|s| s.name.as_str())
                                .eq(self.stages.iter().map(String::as_str))
                            {
                                return Err("FFS stages do not match plan stages".into());
                            }
                            if stages.iter().any(|s| s.external) {
                                return Err("multi-stage FFS cannot mark stages external".into());
                            }
                            if self.slot_layout().is_none()
                                && stages.first().is_some_and(|s| {
                                    s.compression != fstart_core::Compression::None
                                })
                            {
                                return Err(
                                    "initial multi-stage FFS stage must be uncompressed".into()
                                );
                            }
                            if stages.iter().skip(1).any(|s| s.xip) {
                                return Err("only the initial FFS stage may be XIP".into());
                            }
                        }
                    }
                    for req in &image.file_alignments {
                        if req.file.is_empty()
                            || !req.alignment.is_power_of_two()
                            || req.alignment > 4096
                        {
                            return Err(format!(
                                "invalid FFS file alignment for '{}': {}",
                                req.file, req.alignment
                            ));
                        }
                    }
                    ffs_steps.insert(step.name.as_str());
                }
                ImageOperation::X86Flash(image) => {
                    flash_steps += 1;
                    image.validate(self)?;
                }
                ImageOperation::XipFlash(image) => {
                    flash_steps += 1;
                    image.validate(self)?;
                }
                _ => {}
            }
        }
        if flash_steps > 1 {
            return Err("plan has more than one flash composition step".into());
        }
        if let Ok(ffs) = self.ffs_assembly() {
            let has_intel_flash = self.flash_layout().is_some();
            let has_xip_flash = self
                .images
                .iter()
                .any(|step| matches!(step.operation, ImageOperation::XipFlash(_)));
            if !ffs.build.mutable_regions.is_empty() && !has_intel_flash {
                return Err("mutable flash prefixes require an Intel flash step".into());
            }
            if !ffs.build.reserved_regions.is_empty() && !has_xip_flash {
                return Err("reserved flash regions require an XIP flash step".into());
            }
            if ffs.platform.is_x86()
                && ffs.stages.first().is_some_and(|stage| stage.xip)
                && !has_intel_flash
            {
                return Err("x86 XIP initial stage requires an Intel flash step".into());
            }
        }
        Ok(())
    }

    /// The run recipe attaches known steps and declares its own inputs.
    fn validate_run(&self) -> Result<(), String> {
        if let Some(run) = &self.run {
            for artifact in run.media.iter().filter_map(|media| media.artifact()) {
                match artifact {
                    crate::run::RunArtifact::Step(step)
                        if !self.images.iter().any(|image| image.name == *step) =>
                    {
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
        Ok(())
    }

    /// An AMD image's reset stage is linked where the PSP copies it.
    fn validate_amd_efs(&self) -> Result<(), String> {
        // The stage unit's stored bytes are the image the PSP copies; its
        // `.data` may run from a copy elsewhere, as in every noncar image.
        for step in &self.images {
            let ImageOperation::AmdEfs(halves) = &step.operation else {
                continue;
            };
            crate::amd::halves::validate(halves)?;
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
        Ok(())
    }

    /// Bootstrap roles name distinct stages the first one can start.
    fn validate_bootstrap(&self) -> Result<(), String> {
        let mut bootstrap = BTreeSet::new();
        // In a slot layout RO starts its own stage again, from a slot.
        let prolog_body = self.images.iter().any(|step| {
            matches!(
                &step.operation,
                ImageOperation::X86Flash(image) if image.prolog_body().is_some()
            )
        });
        let bootstrap_stages = if prolog_body || self.slot_layout().is_some() {
            self.stages.as_slice()
        } else {
            self.stages.get(1..).unwrap_or(&[])
        };
        for (name, _) in self.bootstrap() {
            if !bootstrap_stages.iter().any(|s| s == name) || !bootstrap.insert(name) {
                return Err(format!("unknown or duplicate bootstrap binding {name}"));
            }
        }
        Ok(())
    }

    /// Check that `data` fits the capacity of `input`. Of an ELF payload only
    /// the loadable segments reach the image, so debug information and
    /// symbols do not count.
    pub fn check_input(&self, input: &InputFile, data: &[u8]) -> Result<(), String> {
        let flattened = input.name == "kernel"
            && self.images.iter().any(|step| match &step.operation {
                ImageOperation::Ffs(ffs) => ffs.payload.as_ref().is_some_and(|payload| {
                    matches!(
                        payload.kind,
                        PayloadKind::CustomElf { .. } | PayloadKind::Coreboot { .. }
                    )
                }),
                _ => false,
            });
        let size = if flattened && !data.is_empty() {
            crate::elf_flat::flatten(data)
                .map_err(|e| format!("{} input: {e}", input.name))?
                .data
                .len()
        } else {
            data.len()
        };
        if size == 0 || size as u64 > input.capacity {
            return Err(format!("{} input is empty or exceeds capacity", input.name));
        }
        Ok(())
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
                stack_audit: None,
            },
            load_address: span.base,
            flat_capacity: span.size,
        };
        BuildPlan {
            slots: None,
            options: Default::default(),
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
                    bootstrap: vec![],
                    stages: vec![FfsStage {
                        name: "launch".into(),
                        load_addr: 0x1000,
                        compression: Compression::None,
                        external: false,
                        xip: false,
                        load_next_stage: None,
                    }],
                    security: default_security_config(),
                    payload: None,
                    microcode: None,
                    data_assets: vec![],
                    file_assets: vec![],
                    file_alignments: vec![],
                    smm: None,
                    fsp: None,
                    boot_image_format: BootImageFormat::None,
                    build: BoardBuildPolicy::default(),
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
                kind: crate::x86_flash::X86FlashKind::TopAligned {
                    size: 0x100_0000,
                    ffs_offset: 0x10_0000,
                },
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
        assert!(plan.ffs_assembly().is_err());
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
            bootstrap: vec![],
            stages: vec![],
            security: default_security_config(),
            payload: None,
            microcode: None,
            data_assets: vec![],
            file_assets: vec![],
            file_alignments: vec![],
            smm: None,
            fsp: None,
            boot_image_format: BootImageFormat::None,
            build: BoardBuildPolicy::default(),
        };
        let plan = |units| BuildPlan {
            slots: None,
            options: Default::default(),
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
    fn elf_payloads_are_measured_by_what_reaches_the_image() {
        let mut elf = crate::elf_flat::tests::elf32(0x8000_0000, &[1; 64], 128);
        elf.resize(4096, 0);
        let input = InputFile {
            name: "kernel".into(),
            default: None,
            capacity: 64,
        };
        let mut plan = fixture();
        assert!(plan.check_input(&input, &elf).is_err());
        let ffs = (plan.images.iter_mut())
            .find_map(|step| match &mut step.operation {
                ImageOperation::Ffs(ffs) => Some(ffs),
                _ => None,
            })
            .unwrap();
        ffs.payload = Some(fstart_core::elf_payload(
            fstart_core::ffs::Compression::None,
        ));
        plan.check_input(&input, &elf).unwrap();
        let tight = InputFile {
            capacity: 63,
            ..input.clone()
        };
        assert!(plan.check_input(&tight, &elf).is_err());
        assert!(plan.check_input(&input, &[]).is_err());
        assert!(plan.check_input(&input, b"not an ELF").is_err());
    }
}
