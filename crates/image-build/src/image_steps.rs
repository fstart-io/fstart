//! Execute a plan's image steps: the one dispatch on image formats.
//!
//! A tool executing a [`BuildPlan`] builds the compilation units, then
//! hands the stage binaries and the caller's external inputs to
//! [`execute`]; it never matches on [`ImageOperation`] itself. Adding a
//! format means adding its operation and its arm here, next to the
//! format's own code — not teaching every tool a new special case.
use crate::build_plan::{BuildPlan, FileBinding, ImageOperation};
use crate::files::Files;
use crate::{StageBinary, amd::halved_flash, ampere::AmpereFlash};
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
    pub version: Option<Release>,
    /// What the image's settings store starts with (`--setting KEY=VALUE`,
    /// Secure Boot), checked against the plan's options
    /// ([`crate::options::Options::seed`]).
    pub settings: &'a crate::options::Settings,
}

impl ImageContext<'_> {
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
    pub notes: Vec<String>,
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

fn stage<'a>(stages: &'a [StageBinary], unit: &str) -> Result<&'a StageBinary, String> {
    stages
        .iter()
        .find(|stage| stage.name == unit)
        .ok_or_else(|| format!("stage unit {unit} was not built"))
}

/// Run every image step of `plan` in order. A plan with no steps has no
/// image contract and is an error here, not an empty success.
pub fn execute(plan: &BuildPlan, ctx: &ImageContext<'_>) -> Result<ImageOutputs, String> {
    plan.validate()?;
    // A halved flash packs the generations whose blobs are there.
    let mut plan = plan.clone();
    halved_flash::keep_present(&mut plan, &|path| {
        ctx.files.named_exists(ctx.workspace_root, Path::new(path))
    })?;
    let plan = &plan;
    if plan.images.is_empty() {
        return Err("plan has no image steps".into());
    }
    let capsule = if let Some(version) = ctx.version {
        if ctx.signing_key.is_none() {
            return Err("a versioned update requires a persistent signing key".into());
        }
        // Only full CrabEFI confirms a trial. Any other release would run
        // out of tries and fall back.
        if !matches!(plan.payload.as_str(), "uefi" | "uefi-ui") {
            return Err(format!(
                "a versioned update requires the uefi or uefi-ui payload, not {}",
                plan.payload
            ));
        }
        let slot_size = plan
            .slot_layout()
            .and_then(|l| l.extent(fstart_ffs::slot_state::Slot::A))
            .ok_or("a versioned update requires an RO/A or RO/A/B layout")?
            .size;
        Some((version, slot_size))
    } else {
        None
    };
    let mut seed = plan.options.seed(ctx.settings)?;
    ctx.files.create_dir_all(ctx.output_dir)?;
    let mut outputs = ImageOutputs {
        artifacts: BTreeMap::new(),
        image: ctx.output_dir.to_path_buf(),
        notes: Vec::new(),
    };
    for step in &plan.images {
        // validate() checked that a consumed step comes earlier.
        let consumed = step
            .operation
            .consumes()
            .map(|name| {
                outputs
                    .artifacts
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("image step {name} produced no artefact"))
            })
            .transpose()?;
        let artifact = match &step.operation {
            ImageOperation::Ffs(image) => {
                let smm_bytes = match &image.smm {
                    Some(smm) => {
                        let path = ctx.smm_images.get(&smm.unit).ok_or_else(|| {
                            format!("SMM unit '{}' produced no image artifact", smm.unit)
                        })?;
                        let bytes = ctx.files.read(path).map_err(|e| {
                            format!("failed to read SMM image {}: {e}", path.display())
                        })?;
                        if let Some(check) = smm.amd_tseg_check {
                            validate_amd_smm_tseg(&bytes, check.tseg_size, check.max_cpus)?;
                        }
                        Some(bytes)
                    }
                    None => None,
                };
                let root_at_start = plan.slot_layout().is_some()
                    || plan.images.iter().any(|later| {
                        matches!(
                            &later.operation,
                            ImageOperation::X86Flash(flash) if flash.prolog_body.is_some()
                        )
                    });
                crate::assemble::FfsStep {
                    ctx,
                    image,
                    smm_image: smm_bytes.as_deref(),
                    root_at_start,
                    capsule,
                }
                .assemble()?
            }
            ImageOperation::AmdEfs(operation) => amd_efs(
                ctx,
                operation,
                consumed.as_deref(),
                seed.take().as_ref(),
                &mut outputs.notes,
            )?,
            ImageOperation::AmdEfsPair(halves) => {
                let mut bytes = Vec::with_capacity(2 * halved_flash::HALF_SIZE);
                let mut receipts = Vec::new();
                let seed = seed.take();
                for half in halves.iter() {
                    let (image, receipt) =
                        build_amd_efs(ctx, half, consumed.as_deref(), seed.as_ref())?;
                    if !image.is_whole_flash(halved_flash::HALF_SIZE as u32) {
                        return Err("AMD EFS pair contains a fragment".into());
                    }
                    let offset = bytes.len();
                    bytes.extend_from_slice(&image.bytes);
                    receipts.push(serde_json::json!({"origin": offset, "image": receipt}));
                }
                let output = ctx.output_dir.join(format!("{}.rom", ctx.board_name));
                write_amd_image(
                    ctx,
                    &output,
                    &bytes,
                    &serde_json::json!({
                        "bytes": bytes.len(), "sha256": sha256(&bytes), "halves": receipts,
                    }),
                )?;
                outputs
                    .notes
                    .push(format!("Paired AMD flash image: {}", output.display()));
                output
            }
            ImageOperation::AmdHalvedFlash(operation) => amd_halved_flash(
                ctx,
                operation,
                consumed.as_deref(),
                seed.take(),
                &mut outputs.notes,
            )?,
            ImageOperation::X86Flash(operation) => {
                x86_flash(ctx, operation, consumed.as_deref(), &mut outputs.notes)?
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
    Ok(outputs)
}

fn ffs_artifact(ffs: Option<&Path>, format: &str) -> Result<PathBuf, String> {
    ffs.map(Path::to_path_buf)
        .ok_or_else(|| format!("{format} step names no FFS step"))
}

/// Lay out an AMD `FSMM` image as the runtime installer will for `max_cpus`
/// threads in `tseg_size` bytes so an oversized image fails at assembly time.
#[cfg(not(target_arch = "wasm32"))]
fn validate_amd_smm_tseg(image: &[u8], tseg_size: u64, max_cpus: u16) -> Result<(), String> {
    use fstart_smm::{CpuSmmLayout, SMM_IDENTITY_TABLE_SIZE, SmmImageHeader, SmramLayout};

    const AMD_SAVE_STATE_SIZE: u32 = 0x400;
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
        save_state_size: AMD_SAVE_STATE_SIZE,
        stack_size: header.stack_size,
        entry_stub_size: stub,
        handler_mem_size: header.handler_mem_size,
        page_table_size: SMM_IDENTITY_TABLE_SIZE,
    };
    let zero = CpuSmmLayout {
        smbase: 0,
        entry_addr: 0,
        save_state_base: 0,
        save_state_top: 0,
        stack_bottom: 0,
        stack_top: 0,
    };
    let mut cpus = vec![zero; usize::from(max_cpus)];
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

/// Compose the consumed FFS artefact and the linked stage into an x86
/// flash image, written next to the FFS as `<ffs>.rom`.
fn x86_flash(
    ctx: &ImageContext<'_>,
    operation: &crate::x86_flash::X86FlashAssembly,
    ffs: Option<&Path>,
    notes: &mut Vec<String>,
) -> Result<PathBuf, String> {
    let ffs_path = ffs_artifact(ffs, "x86 flash")?;
    let stage = stage(ctx.stages, &operation.stage_unit)?;
    let (image, composed) = operation.compose(
        &ctx.files.read(&ffs_path)?,
        &ctx.files.read(&stage.path)?,
        &stage.path,
    )?;
    notes.extend(composed);
    let out = ffs_path.with_extension("rom");
    ctx.files.write(&out, &image)?;
    notes.push(format!(
        "x86 flash image: {} ({} MiB, FFS at {:#x})",
        out.display(),
        image.len() >> 20,
        operation.ffs_offset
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
    operation: &crate::amd::assembly::AmdAssembly,
    ffs: Option<&Path>,
    seed: Option<&crate::options::Seed>,
    notes: &mut Vec<String>,
) -> Result<PathBuf, String> {
    let (image, receipt) = build_amd_efs(ctx, operation, ffs, seed)?;
    let whole = image.is_whole_flash(operation.flash_size);
    let output = ctx.output_dir.join(if whole {
        format!("{}.rom", ctx.board_name)
    } else {
        format!("{}-psp-fragment.bin", ctx.board_name)
    });
    write_amd_image(ctx, &output, &image.bytes, &receipt)?;
    notes.push(if whole {
        format!(
            "AMD flash image: {} (reset image at {:#x})",
            output.display(),
            image.facts.reset_offset
        )
    } else {
        format!(
            "PSP partition fragment {} at flash offset {:#x}; NOT a factory/flash-ready image",
            output.display(),
            image.offset
        )
    });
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

/// Compose the consumed FFS artefact and the reset stage with the halves
/// packed from their files. Writes `<ffs>.rom`.
fn amd_halved_flash(
    ctx: &ImageContext<'_>,
    image: &halved_flash::AmdHalvedFlashAssembly,
    ffs: Option<&Path>,
    seed: Option<crate::options::Seed>,
    notes: &mut Vec<String>,
) -> Result<PathBuf, String> {
    use halved_flash::{HALF_SIZE, HalfAction, name};
    let plan = &image.compose;
    // The options' store is the flash plan's: seeded where the boot reads.
    if let Some(seed) = &seed
        && plan
            .nvram
            .map(|slot| (slot.flash_offset, slot.size as usize))
            != Some((seed.offset, seed.bytes.len()))
    {
        return Err(format!(
            "settings: the options' store at {:#x} is not the flash plan's {:x?}",
            seed.offset, plan.nvram
        ));
    }
    let rom = halved_flash::packed_rom(&image.packed, plan, &|path: &str| {
        ctx.files.read_named(ctx.workspace_root, Path::new(path))
    })?;
    for half in &image.packed {
        notes.push(format!(
            "AMD {} PSP firmware packed from its files",
            name(half.generation)
        ));
    }
    let ffs_path = ffs_artifact(ffs, "AMD halved flash")?;
    let ffs = ctx.files.read(&ffs_path)?;
    let reset = stage(ctx.stages, &image.stage_unit)?;
    let flash = halved_flash::compose_seeded(
        &rom,
        plan,
        &ctx.files.read(&reset.run_path)?,
        &ffs,
        seed.as_ref().map(|seed| seed.bytes.as_slice()),
    )?;
    if !flash.patched.locator || !flash.patched.flash {
        notes.push(
            "warning: the AMD reset stage unit links no FFS locator or flash anchor; \
             it cannot read its FFS"
                .into(),
        );
    }
    let survey = &flash.survey;
    for (half, action) in &survey.halves {
        match action {
            HalfAction::Compose(layout) => notes.push(format!(
                "AMD {half:?} half ({}): EFS and directories to {:#x}",
                name(layout.generation),
                layout.prefix_end,
            )),
            HalfAction::Keep(generation) => notes.push(format!(
                "warning: AMD {half:?} half kept ({}: not supported by the board)",
                generation.map_or("no EFS", name),
            )),
        }
    }
    let reset_copies = if survey.composed().count() == 1 || flash.image.len() == HALF_SIZE {
        "one composed half"
    } else {
        "each half"
    };
    let out = ffs_path.with_extension("rom");
    ctx.files.write(&out, &flash.image)?;
    notes.push(format!(
        "AMD halved flash image: {} ({} MiB); FFS {:#x} of {:#x} bytes at {:#x}..{:#x}; \
         reset image {:#x} bytes at {:#x} ({reset_copies})",
        out.display(),
        flash.image.len() >> 20,
        ffs.len(),
        survey.ffs_capacity(),
        survey.ffs.start,
        survey.ffs.end,
        plan.reset.size,
        plan.reset.flash_offset,
    ));
    Ok(out)
}
