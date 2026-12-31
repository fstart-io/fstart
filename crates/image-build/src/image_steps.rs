//! Execute a plan's image steps: the one dispatch on image formats.
//!
//! A tool executing a [`BuildPlan`] builds the compilation units, then
//! hands the stage binaries and the caller's external inputs to
//! [`execute`]; it never matches on [`ImageOperation`] itself. Adding a
//! format means adding its operation and its arm here, next to the
//! format's own code — not teaching every tool a new special case.
use crate::build_plan::{BuildPlan, FileBinding, ImageOperation};
use crate::files::Files;
use crate::{StageBinary, amd::halves, ampere::AmpereFlash};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// Signed release metadata. A firmware version orders updates within a
/// product, while a security version participates in the TPM rollback floor.
#[derive(Clone, Copy, Debug)]
pub struct Release {
    pub firmware: core::num::NonZeroU32,
    pub security: u64,
    /// Also wrap the signed slot for CrabEFI capsule delivery.
    pub capsule: bool,
}

/// A factory image may also ship an update. A field update must name the
/// installed ROM or its signed deployment manifest and a new release.
#[derive(Debug)]
pub enum ImageMode {
    Factory(Option<Release>),
    Update {
        installed: Vec<u8>,
        release: Release,
    },
}

impl Default for &ImageMode {
    fn default() -> Self {
        &ImageMode::Factory(None)
    }
}

impl ImageMode {
    pub fn release(&self) -> Option<Release> {
        match self {
            Self::Factory(release) => *release,
            Self::Update { release, .. } => Some(*release),
        }
    }

    pub fn installed(&self) -> Option<&[u8]> {
        match self {
            Self::Factory(_) => None,
            Self::Update { installed, .. } => Some(installed),
        }
    }
}

/// Everything an image step may consume besides the plan itself.
pub struct ImageContext<'a> {
    /// Where the steps read their inputs and write their artefacts: the
    /// disk, or an in-memory tree for a bundle ([`crate::bundle`]).
    pub files: &'a dyn Files,
    pub workspace_root: &'a Path,
    pub board_dir: &'a Path,
    pub board_name: &'a str,
    pub stages: &'a [StageBinary],
    /// Standalone `FSMM` handler images keyed by compilation unit name.
    pub smm_images: &'a BTreeMap<String, PathBuf>,
    pub output_dir: &'a Path,
    /// External files bound by name (`--input NAME=PATH`), as declared by
    /// the plan's `inputs`.
    pub inputs: &'a BTreeMap<String, PathBuf>,
    /// Named files for a coreboot payload (`--payload-file NAME=PATH`).
    pub payload_files: &'a [(String, String)],
    pub signing_key: Option<&'a Path>,
    pub mode: &'a ImageMode,
    /// What the image's settings store starts with (`--setting KEY=VALUE`,
    /// Secure Boot), checked against the plan's options
    /// ([`crate::options::Options::seed`]).
    pub settings: &'a crate::options::Settings,
}

impl ImageContext<'_> {
    fn check_release(&self, plan: &BuildPlan) -> Result<(), String> {
        if let Some(release) = self.mode.release() {
            if self.signing_key.is_none() {
                return Err("a versioned update requires a persistent signing key".into());
            }
            if plan.slot_layout().is_none() {
                return Err("a versioned update requires an RO/A or RO/A/B layout".into());
            }
            let support = plan.slot_support();
            let consumer = match self.mode {
                ImageMode::Factory(_) => Some(plan.payload.as_str()),
                ImageMode::Update { .. } if support.can_update() => None,
                ImageMode::Update { .. } => {
                    return Err(
                        "factory slots only: this boot path cannot try and confirm an update"
                            .into(),
                    );
                }
            };
            if release.capsule && !support.offers_capsule(consumer) {
                return Err("no capsule installer for this platform or factory payload".into());
            }
        }
        Ok(())
    }

    /// The external file bound to `name`, if any.
    pub(crate) fn input(&self, name: &str) -> Result<Option<String>, String> {
        self.inputs
            .get(name)
            .map(|path| {
                path.to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| format!("input {name} path is not UTF-8"))
            })
            .transpose()
    }
}

/// The artefacts of the executed steps, by step name, with the final
/// image and human-readable notes the steps produced.
#[derive(Debug)]
pub struct ImageOutputs {
    pub artifacts: BTreeMap<String, PathBuf>,
    /// The last step's artefact: the image `assemble` reports.
    pub image: PathBuf,
    /// Signed filesystem length and usable bytes per copy, after donor selection.
    pub ffs_usage: Option<(u64, u64)>,
    pub notes: Vec<String>,
}

impl ImageOutputs {
    fn publish(
        &mut self,
        ctx: &ImageContext<'_>,
        extension: &str,
        bytes: &[u8],
    ) -> Result<PathBuf, String> {
        let path = ctx
            .output_dir
            .join(format!("{}.{extension}", ctx.board_name));
        ctx.files.write(&path, bytes)?;
        self.notes
            .push(format!("signed {extension}: {}", path.display()));
        self.artifacts.insert(extension.into(), path.clone());
        Ok(path)
    }

    fn publish_update(
        &mut self,
        ctx: &ImageContext<'_>,
        update: crate::assemble::SlotUpdate,
    ) -> Result<PathBuf, String> {
        if let Some(capsule) = update.capsule {
            self.publish(ctx, "cap", &capsule)?;
        }
        self.publish(ctx, crate::deployment::UPDATE, &update.slot)
    }
}

/// A declared file input, read with its size bound enforced: a blob, or
/// a path resolved against the workspace root unless absolute
/// ([`Files::read_named`]).
fn read_binding(files: &dyn Files, root: &Path, binding: &FileBinding) -> Result<Vec<u8>, String> {
    let source = Path::new(&binding.path);
    let size = files.named_len(root, source)?;
    if size == 0 || size > binding.capacity {
        return Err(format!(
            "{}: image input is not a nonempty bounded regular file",
            source.display()
        ));
    }
    let bytes = files.read_named(root, source)?;
    if bytes.is_empty() || bytes.len() as u64 > binding.capacity {
        return Err(format!(
            "{}: image input changed outside its size bound",
            source.display()
        ));
    }
    Ok(bytes)
}

fn sha256(bytes: &[u8]) -> String {
    fstart_crypto::digest::hash_sha256(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(crate) fn stage<'a>(stages: &'a [StageBinary], unit: &str) -> Result<&'a StageBinary, String> {
    stages
        .iter()
        .find(|stage| stage.name == unit)
        .ok_or_else(|| format!("stage unit {unit} was not built"))
}

/// Only a signed FFS that meets the deployment contract can establish a
/// capacity limit. Missing inputs and invalid images are build failures.
#[derive(Debug)]
pub enum ImageError {
    SlotCapacity { required: usize, available: usize },
    Failed(String),
}

impl std::fmt::Display for ImageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SlotCapacity {
                required,
                available,
            } => write!(
                f,
                "FFS needs {required} bytes, only {available} bytes available per copy"
            ),
            Self::Failed(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ImageError {}

impl From<String> for ImageError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<&str> for ImageError {
    fn from(message: &str) -> Self {
        Self::Failed(message.to_owned())
    }
}

impl From<ImageError> for String {
    fn from(error: ImageError) -> Self {
        error.to_string()
    }
}

/// Run all factory steps in order, or only the signed FFS step for a field
/// update. A plan without image steps has no image contract.
pub fn execute(plan: &BuildPlan, ctx: &ImageContext<'_>) -> Result<ImageOutputs, ImageError> {
    plan.validate()?;
    // A flash of two halves packs the SoCs whose blobs are there.
    let mut plan = plan.clone();
    halves::keep_present(&mut plan, &|path| {
        ctx.files.named_exists(ctx.workspace_root, Path::new(path))
    })?;
    let plan = &plan;
    if plan.images.is_empty() {
        return Err("plan has no image steps".into());
    }
    ctx.check_release(plan)?;
    ctx.files.create_dir_all(ctx.output_dir)?;
    let mut outputs = ImageOutputs {
        artifacts: BTreeMap::new(),
        image: ctx.output_dir.to_path_buf(),
        ffs_usage: None,
        notes: Vec::new(),
    };
    if let ImageMode::Update { .. } = ctx.mode {
        if !ctx.settings.is_empty() {
            return Err("a slot update cannot initialize the installed settings store".into());
        }
        // Only pack the signed slot. No factory step may create an RO image
        // or initialize a fresh settings store during an update.
        let packed = pack_ffs(plan, ctx, plan.ffs_assembly()?)?;
        let update = packed
            .deployment
            .and_then(|files| files.update)
            .ok_or("the plan produced no slot update")?;
        outputs.image = outputs.publish_update(ctx, update)?;
        return Ok(outputs);
    }
    let mut seed = plan.options.seed(ctx.settings)?;
    let mut ffs_output = None;
    for step in &plan.images {
        // validate() checked that a consumed step comes earlier.
        let consumed_name = step.operation.consumes();
        let consumed = consumed_name
            .map(|name| {
                outputs
                    .artifacts
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("image step {name} produced no artefact"))
            })
            .transpose()?;
        // A validated plan has at most one FFS step and only consumes that step.
        let consumed_ffs = consumed_name.and(ffs_output.as_ref());
        let artifact = match &step.operation {
            ImageOperation::Ffs(image) => {
                let ffs_out = pack_ffs(plan, ctx, image)?.write_factory(ctx)?;
                let path = ffs_out.path.clone();
                let capacity = plan.images.iter().find_map(|step| match &step.operation {
                    ImageOperation::X86Flash(op) => op.prolog_body().map(|cfg| cfg.region_size),
                    ImageOperation::AmdEfs(halves) => halves
                        .iter()
                        .filter_map(|half| half.ffs.as_ref().map(|window| u64::from(window.size)))
                        .min(),
                    ImageOperation::XipFlash(op) => Some(op.firmware.size),
                    _ => None,
                });
                if let Some(available) = capacity {
                    let required = ffs_out.ffs_size;
                    if required > available {
                        return Err(ImageError::SlotCapacity {
                            required: usize::try_from(required)
                                .map_err(|_| "FFS length exceeds address space")?,
                            available: usize::try_from(available)
                                .map_err(|_| "FFS capacity exceeds address space")?,
                        });
                    }
                    outputs.ffs_usage = Some((required, available));
                }
                let has_flash_summary = plan.images.iter().any(|step| match &step.operation {
                    ImageOperation::XipFlash(_) => true,
                    ImageOperation::X86Flash(flash) => flash.intel_layout().is_some(),
                    _ => false,
                });
                if !has_flash_summary {
                    print_summary(ctx, &path, &ffs_out, &crate::summary::Placement::bare())?;
                }
                ffs_output = Some(ffs_out);
                path
            }
            ImageOperation::AmdEfs(halves) => amd_efs(
                ctx,
                halves,
                consumed.as_deref(),
                seed.take().as_ref(),
                &mut outputs.notes,
            )?,
            ImageOperation::X86Flash(operation) => x86_flash(
                ctx,
                operation,
                consumed.as_deref(),
                consumed_ffs,
                &mut outputs.notes,
            )?,
            ImageOperation::XipFlash(operation) => {
                xip_flash(ctx, operation, consumed_ffs, &mut outputs.notes)?
            }
            ImageOperation::AmpereFlash(operation) => {
                ampere_flash(ctx, operation, &mut outputs.notes)?
            }
        };
        outputs.image = artifact.clone();
        outputs.artifacts.insert(step.name.clone(), artifact);
    }
    if seed.is_some() {
        return Err("settings: no image step holds the settings store".into());
    }
    outputs.notes.extend(ctx.settings.notes());
    // Publish release files only once every factory step has succeeded.
    if let Some(files) = ffs_output.and_then(|ffs| ffs.deployment) {
        outputs.publish(ctx, crate::deployment::FILE, &files.manifest)?;
        if let Some(update) = files.update {
            outputs.publish_update(ctx, update)?;
        }
    }
    Ok(outputs)
}

fn pack_ffs(
    plan: &BuildPlan,
    ctx: &ImageContext<'_>,
    image: &crate::build_plan::FfsAssembly,
) -> Result<crate::assemble::PackedFfs, ImageError> {
    let smm_bytes = match &image.smm {
        Some(smm) => {
            let path = ctx
                .smm_images
                .get(&smm.unit)
                .ok_or_else(|| format!("SMM unit '{}' produced no image artifact", smm.unit))?;
            let bytes = ctx
                .files
                .read(path)
                .map_err(|e| format!("failed to read SMM image {}: {e}", path.display()))?;
            if let Some(check) = smm.amd_tseg_check {
                validate_amd_smm_tseg(&bytes, check.tseg_size, check.max_cpus)?;
            }
            Some(bytes)
        }
        None => None,
    };
    let flash_layout = plan
        .flash_layout()
        .map(crate::plan::FlashTransport::decode)
        .transpose()?;
    let root_at_start = plan.slot_layout().is_some()
        || plan.images.iter().any(|step| {
            matches!(
                &step.operation,
                ImageOperation::X86Flash(flash) if flash.prolog_body().is_some()
            )
        });
    crate::assemble::FfsStep {
        ctx,
        image,
        flash_layout: flash_layout.as_ref(),
        smm_image: smm_bytes.as_deref(),
        root_at_start,
        plan,
    }
    .assemble()
}

fn ffs_artifact(ffs: Option<&Path>, format: &str) -> Result<PathBuf, String> {
    ffs.map(Path::to_path_buf)
        .ok_or_else(|| format!("{format} step names no FFS step"))
}

/// Lay out an AMD `FSMM` image as the runtime installer will for `max_cpus`
/// threads in `tseg_size` bytes so an oversized image fails at assembly time.
#[cfg(not(target_arch = "wasm32"))]
fn validate_amd_smm_tseg(image: &[u8], tseg_size: u64, max_cpus: u16) -> Result<(), String> {
    use fstart_smm::{
        CpuSmmLayout, SMM_IDENTITY_TABLE_SIZE, SmmImageHeader, SmramLayout, X86_SAVE_STATE_SIZE,
    };

    let header = SmmImageHeader::parse(image).map_err(|e| format!("SMM image: {e:?}"))?;
    if header.entry_count < max_cpus {
        return Err(format!(
            "SMM image has {} entry stubs for {max_cpus} CPUs",
            header.entry_count
        ));
    }
    let stub = (0..max_cpus)
        .map(|i| header.entry(image, i).map(|e| e.stub_size))
        .try_fold(0, |max, size| size.map(|s| max.max(s)))
        .map_err(|e| format!("SMM image: {e:?}"))?;
    let layout = SmramLayout {
        smram_base: 1 << 31,
        smram_size: tseg_size,
        entry_count: max_cpus,
        save_state_size: X86_SAVE_STATE_SIZE,
        stack_size: header.stack_size,
        entry_stub_size: stub,
        handler_mem_size: header.handler_mem_size,
        page_table_size: SMM_IDENTITY_TABLE_SIZE,
    };
    let mut cpus = vec![CpuSmmLayout::ZERO; usize::from(max_cpus)];
    fstart_smm::compute_cpu_layout(&layout, &mut cpus).map_err(|e| {
        format!("SMM image does not fit {tseg_size:#x}-byte TSEG for {max_cpus} CPUs: {e:?}")
    })?;
    Ok(())
}

/// Browser (wasm32) bundle composition receives a pre-validated SMM binary
/// from the host build and does not link `fstart-smm`.
#[cfg(target_arch = "wasm32")]
fn validate_amd_smm_tseg(_image: &[u8], _tseg_size: u64, _max_cpus: u16) -> Result<(), String> {
    Ok(())
}

fn print_summary(
    ctx: &ImageContext<'_>,
    out_path: &Path,
    ffs: &crate::assemble::FfsOutput,
    placement: &crate::summary::Placement,
) -> Result<(), String> {
    let file_size = ctx
        .files
        .len(out_path)
        .map_err(|e| format!("failed to stat {}: {e}", out_path.display()))?;
    let shown_path = out_path
        .strip_prefix(ctx.workspace_root)
        .unwrap_or(out_path);
    eprint!(
        "\n{}",
        crate::summary::render(
            &shown_path.display().to_string(),
            file_size,
            ffs.ffs_size,
            &ffs.manifest,
            placement,
        )
    );
    Ok(())
}

/// Compose the consumed FFS artefact and the linked stage into an x86
/// flash image: `<board>-<mib>m.pflash` for Intel legacy/IFD layouts, or
/// `<ffs>.rom` for QEMU Q35.
fn x86_flash(
    ctx: &ImageContext<'_>,
    operation: &crate::x86_flash::X86FlashAssembly,
    ffs: Option<&Path>,
    ffs_output: Option<&crate::assemble::FfsOutput>,
    notes: &mut Vec<String>,
) -> Result<PathBuf, String> {
    let ffs_path = ffs_artifact(ffs, "x86 flash")?;
    let stage = stage(ctx.stages, &operation.stage_unit)?;
    let ffs_bytes = ctx.files.read(&ffs_path)?;
    let stage_elf = ctx.files.read(&stage.path)?;
    if operation.intel_layout().is_some() {
        let ffs_out = ffs_output.ok_or("Intel flash step missing FFS output metadata")?;
        let (image, placement) = if operation.prolog_body().is_some() {
            crate::intel_assembly::compose(
                operation,
                &ffs_bytes,
                &stage_elf,
                &stage.path,
                ffs_out,
                notes,
            )?
        } else {
            let (initial, placed): (Vec<_>, Vec<_>) = ffs_out
                .external_files
                .iter()
                .partition(|file| file.file == stage.name);
            let [sealed] = initial.as_slice() else {
                return Err(format!(
                    "Intel flash requires exactly one sealed external '{}' image (found {})",
                    stage.name,
                    initial.len()
                ));
            };
            operation.compose_intel(
                &ffs_bytes,
                &stage_elf,
                &stage.path,
                sealed,
                &placed,
                ffs_out.fit.as_ref(),
            )?
        };
        let mib = image.len() / (1024 * 1024);
        let out = ffs_path.with_file_name(format!("{}-{mib}m.pflash", ctx.board_name));
        ctx.files.write(&out, &image)?;
        print_summary(ctx, &out, ffs_out, &placement)?;
        return Ok(out);
    }
    let (image, composed) = operation.compose(&ffs_bytes, &stage_elf, &stage.path)?;
    notes.extend(composed);
    let out = ffs_path.with_extension("rom");
    ctx.files.write(&out, &image)?;
    let ffs_offset = match &operation.kind {
        crate::x86_flash::X86FlashKind::TopAligned { ffs_offset, .. }
        | crate::x86_flash::X86FlashKind::PrologBody { ffs_offset, .. } => *ffs_offset,
        crate::x86_flash::X86FlashKind::Intel(_) => unreachable!(),
    };
    notes.push(format!(
        "x86 flash image: {} ({} MiB, FFS at {ffs_offset:#x})",
        out.display(),
        image.len() >> 20,
    ));
    Ok(out)
}

/// Compose a non-x86 XIP flash image (`<board>-<mib>m.pflash`) for ASPEED BMC
/// or QEMU banked/pflash machines.
fn xip_flash(
    ctx: &ImageContext<'_>,
    operation: &crate::xip_flash::XipFlashAssembly,
    ffs_output: Option<&crate::assemble::FfsOutput>,
    notes: &mut Vec<String>,
) -> Result<PathBuf, String> {
    let ffs_out = ffs_output.ok_or("XIP flash step names no FFS step")?;
    let stage = stage(ctx.stages, &operation.stage_unit)?;
    let ffs_bytes = ctx.files.read(&ffs_out.path)?;
    let (image, placement) = operation.compose(
        &ffs_bytes,
        &ffs_out.trust_bytes,
        ffs_out.anchor_offset,
        || {
            ctx.files
                .read(&stage.path)
                .map_err(|e| format!("failed to read bootblock ELF {}: {e}", stage.path.display()))
        },
        &stage.path,
        || {
            ctx.files.read(&stage.run_path).map_err(|e| {
                format!(
                    "failed to read RAM-linked bootblock binary {}: {e}",
                    stage.run_path.display()
                )
            })
        },
    )?;
    let mib = image.len() / (1024 * 1024);
    let out = ffs_out
        .path
        .with_file_name(format!("{}-{mib}m.pflash", ctx.board_name));
    ctx.files.write(&out, &image)?;
    print_summary(ctx, &out, ffs_out, &placement)?;
    notes.push(format!(
        "XIP flash image: {} ({mib} MiB, FFS at {:#x})",
        out.display(),
        placement.ffs_offset
    ));
    Ok(out)
}

/// The machine's flash with our BL33, written as `<board>.rom`.
fn ampere_flash(
    ctx: &ImageContext<'_>,
    operation: &AmpereFlash,
    notes: &mut Vec<String>,
) -> Result<PathBuf, String> {
    let flash = ctx
        .input(AmpereFlash::FLASH)?
        .ok_or("the image needs a dump of the board's whole flash: --input flash=PATH")?;
    let bl33 = stage(ctx.stages, &operation.stage_unit)?;
    let image = AmpereFlash::compose(
        &ctx.files.read(Path::new(&flash))?,
        &ctx.files.read(&bl33.run_path)?,
        &crate::tfa::signing_key(ctx.files, ctx.signing_key)?,
    )?;
    let out = ctx.output_dir.join(format!("{}.rom", ctx.board_name));
    ctx.files.write(&out, &image)?;
    notes.push(format!(
        "Altra flash image: {}, only for the machine the dump is from",
        out.display()
    ));
    Ok(out)
}

/// Compose an AMD EFS image from its PSP firmware sources, the reset
/// stage and the consumed FFS artefact if the image has a window for
/// it, with a receipt of its inputs.
fn amd_efs(
    ctx: &ImageContext<'_>,
    halves: &[crate::amd::assembly::AmdAssembly],
    ffs: Option<&Path>,
    seed: Option<&crate::options::Seed>,
    notes: &mut Vec<String>,
) -> Result<PathBuf, String> {
    let mut bytes = Vec::new();
    let mut receipts = Vec::new();
    for half in halves {
        let (image, receipt) = build_amd_efs(ctx, half, ffs, seed)?;
        let whole = image.is_whole_flash(half.flash_size);
        notes.push(if whole {
            format!(
                "AMD flash image from {:#x}: reset image at {:#x}",
                bytes.len(),
                bytes.len() + image.facts.reset_offset as usize
            )
        } else {
            format!(
                "PSP partition fragment at flash offset {:#x}; NOT a factory/flash-ready image",
                image.offset
            )
        });
        receipts.push((bytes.len(), whole, receipt));
        bytes.extend(image.bytes);
    }
    if halves.len() > 1 {
        halves::check_boot_order(halves, &bytes)?;
    }
    let output = ctx.output_dir.join(match receipts.as_slice() {
        [(_, false, _)] => format!("{}-psp-fragment.bin", ctx.board_name),
        _ => format!("{}.rom", ctx.board_name),
    });
    let receipt = match receipts.as_slice() {
        [(_, _, receipt)] => receipt.clone(),
        halves => serde_json::json!({
            "bytes": bytes.len(),
            "sha256": sha256(&bytes),
            "halves": halves
                .iter()
                .map(|(origin, _, receipt)| {
                    serde_json::json!({"origin": origin, "image": receipt})
                })
                .collect::<Vec<_>>(),
        }),
    };
    write_amd_image(ctx, &output, &bytes, &receipt)?;
    notes.push(format!("AMD image: {}", output.display()));
    Ok(output)
}

fn build_amd_efs(
    ctx: &ImageContext<'_>,
    operation: &crate::amd::assembly::AmdAssembly,
    ffs: Option<&Path>,
    seed: Option<&crate::options::Seed>,
) -> Result<(crate::amd::assembly::AmdImage, serde_json::Value), String> {
    let bindings = operation.bindings()?;
    let sources = bindings
        .iter()
        .map(|binding| read_binding(ctx.files, ctx.workspace_root, binding))
        .collect::<Result<Vec<_>, _>>()?;
    let reset = stage(ctx.stages, &operation.stage_unit)?;
    let reset_bytes = ctx.files.read(&reset.run_path)?;
    let ffs_bytes = match &operation.ffs {
        Some(_) => Some(ctx.files.read(&ffs_artifact(ffs, "AMD EFS")?)?),
        None => None,
    };
    let source_refs: Vec<_> = sources.iter().map(Vec::as_slice).collect();
    let image =
        operation.assemble_seeded(&source_refs, &reset_bytes, ffs_bytes.as_deref(), seed)?;
    let whole = image.is_whole_flash(operation.flash_size);
    let receipt = serde_json::json!({
        "flash_offset": image.offset,
        "bytes": image.bytes.len(),
        "whole_flash": whole,
        "sha256": sha256(&image.bytes),
        "efs": image.facts.efs,
        "reset_offset": image.facts.reset_offset,
        "reset_destination": image.facts.reset_destination,
        "reset_size": image.facts.reset_size,
        "apob_destination": image.facts.apob_destination,
        "inputs": bindings.iter().zip(&sources).map(|(binding, bytes)| serde_json::json!({
            "environment": binding.environment, "path": binding.path, "sha256": sha256(bytes),
        })).collect::<Vec<_>>(),
        "reset_flat": reset.run_path,
        "reset_sha256": sha256(&reset_bytes),
        "ffs_sha256": ffs_bytes.as_deref().map(sha256),
    });
    Ok((image, receipt))
}

fn write_amd_image(
    ctx: &ImageContext<'_>,
    output: &Path,
    bytes: &[u8],
    receipt: &serde_json::Value,
) -> Result<(), String> {
    ctx.files.write(output, bytes)?;
    ctx.files.write(
        &output.with_extension("json"),
        &serde_json::to_vec_pretty(receipt).map_err(|e| e.to_string())?,
    )
}
