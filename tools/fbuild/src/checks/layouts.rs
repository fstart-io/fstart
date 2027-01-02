//! The host gate covers every supported payload and entry mode. The release
//! gate packs the same linked binaries three ways and checks the flash bytes.

use crate::{
    board_manifest::{self, BoardManifest},
    build_board::BuildResult,
    payload::{PayloadChoice, PlanArgs},
    plan_executor::Resolved,
    profile_source::{ProfileSource, load_profile},
};
use clap::ValueEnum;
use fstart_core::{
    Platform,
    prolog::{PROLOG_CONFIG_ADDR, PROLOG_CONFIG_SIZE, PrologConfig},
};
use fstart_ffs::{
    mark::{self, MARK_SIZE, MARKS_OFFSET, MARKS_SIZE},
    root::{ROOT_SIZE, Root},
    slot_state::{Slot, SlotLayout},
};
use fstart_image_build::{
    build_plan::{BuildPlan, ImageOperation},
    files::{BLOBS_DIR, HostFiles},
    image_steps::{self, ImageContext, ImageError},
    plan::{BuildSelection, PlanError, options::BLOBS},
    x86_flash::{SlotLayoutKind, X86FlashKind, X86SlotLayout},
};
use std::{collections::BTreeSet, fs, path::Path};

use SlotLayoutKind::{Plain, RoA, RoAB};

/// The same firmware table that `bundle` uses to request a complete flash
/// plan. Planning only needs the directory name, never substitute firmware.
fn packs_donor(source: &ProfileSource) -> bool {
    !source.package["metadata"]["fstart"]["amd"].is_null()
}

/// A plan can contain two independently bootable images. Checking the first
/// one via `slot_layout()` alone would miss a plain upper half.
fn check_flash(plan: &BuildPlan, layout: SlotLayoutKind) -> Result<usize, String> {
    plan.check_layout(layout).map_err(|e| e.to_string())?;
    let (ffs, _) = plan.ffs_step().ok_or("missing FFS image")?;
    match plan.images.last().map(|step| &step.operation) {
        Some(ImageOperation::X86Flash(flash)) if flash.ffs == ffs => {
            let config = flash.prolog_body().ok_or("missing x86_64 reset prolog")?;
            if config.slot_layout.map_or(Plain, X86SlotLayout::kind) != layout {
                return Err(format!("final flash is not {}", layout.name()));
            }
            Ok(1)
        }
        Some(ImageOperation::AmdEfs(halves)) if !halves.is_empty() => {
            for (index, half) in halves.iter().enumerate() {
                let actual = half.slots.map_or(Plain, X86SlotLayout::kind);
                if actual != layout || half.ffs.as_ref().is_none_or(|window| window.step != ffs) {
                    return Err(format!(
                        "half {index}: expected {} flash with FFS, got {} with {:?}",
                        layout.name(),
                        actual.name(),
                        half.ffs
                    ));
                }
            }
            Ok(halves.len())
        }
        _ => Err("no final flash step consuming the FFS".into()),
    }
}

fn compare(plain: &BuildPlan, plan: &BuildPlan, layout: SlotLayoutKind) -> Result<(), String> {
    if check_flash(plain, Plain)? != check_flash(plan, layout)? {
        return Err("number of bootable flash images changed relative to plain".into());
    }
    let units = |plan: &BuildPlan| serde_json::to_vec(&plan.units).map_err(|e| e.to_string());
    if plain.payload != plan.payload || plain.stages != plan.stages || units(plain)? != units(plan)?
    {
        return Err("payload, stage list or compilation units changed relative to plain".into());
    }
    // The full plan names every CPU. A single-generation donor must retain
    // exactly its own reset body, even when it is the second linked unit.
    if let Some(ImageOperation::AmdEfs(halves)) = plan.images.last().map(|s| &s.operation)
        && halves.len() == 2
    {
        use fstart_image_build::amd::{assembly::Firmware, halves::keep_present};
        for half in halves {
            let Firmware::Packed { files, .. } = &half.firmware else {
                return Err("a paired image requires packed PSP firmware".into());
            };
            let mut one = plan.clone();
            keep_present(&mut one, &|path| {
                Ok(files.psp.iter().any(|file| file.path == path))
            })?;
            one.validate()?;
            if check_flash(&one, layout)? != 1 || one.stages != [half.stage_unit.as_str()] {
                return Err(format!("wrong reset body for {} alone", half.stage_unit));
            }
        }
    }
    Ok(())
}

fn check_board(root: &Path, board: &BoardManifest) -> Result<(usize, usize), String> {
    let source = load_profile(root, board)?;
    let resolve = |selection| Resolved::try_load_with_profile(root, board, &source, selection);
    let mut base = BuildSelection::default();
    if packs_donor(&source) {
        base.set_option(BLOBS, BLOBS_DIR);
    }
    let default = resolve(base.clone()).map_err(|e| format!("default plain: {e}"))?;
    let images = check_flash(&default.plan, Plain)?;
    let mut modes = BTreeSet::from([None]);
    if let Some(run) = &default.plan.run {
        modes.extend(
            run.tests
                .iter()
                .filter_map(|test| test.options.get("entry-mode"))
                .map(Some),
        );
    }
    let mut checked = 0;
    let mut failures = Vec::new();
    for mode in modes {
        let mut selection = base.clone();
        if let Some(mode) = mode {
            selection.set_option("entry-mode", mode);
        }
        for &payload in PayloadChoice::value_variants() {
            let name = payload.as_str();
            selection.payload = Some(name.into());
            let case = format!(
                "{name} entry-mode={}",
                mode.map_or("default", String::as_str)
            );
            // Only plain decides whether a payload exists for this mode. Its
            // default payload must always work, and no layout can opt out.
            let plain = match resolve(selection.clone()) {
                Ok(resolved) if resolved.payload() == name => resolved,
                Ok(resolved) => {
                    failures.push(format!("{case} plain selected {}", resolved.payload()));
                    continue;
                }
                Err(PlanError::UnsupportedPayload(_)) if name != default.payload() => continue,
                Err(e) => {
                    failures.push(format!("{case} plain: {e}"));
                    continue;
                }
            };
            for layout in [RoA, RoAB] {
                let result = resolve(BuildSelection {
                    layout,
                    ..selection.clone()
                })
                .map_err(|e| e.to_string())
                .and_then(|resolved| compare(&plain.plan, &resolved.plan, layout));
                if let Err(e) = result {
                    failures.push(format!("{case} {}: {e}", layout.name()));
                }
            }
            checked += 1;
        }
    }
    if checked == 0 {
        failures.push("no supported payloads".into());
    }
    if failures.is_empty() {
        Ok((checked, images))
    } else {
        Err(failures.join("\n"))
    }
}

/// The same inventory drives the plan gate and a full `build-boards` run.
pub fn layout_targets(inventory: &[BoardManifest]) -> Result<Vec<String>, String> {
    let mut targets = Vec::new();
    let mut variants = 0;
    let mut x86 = 0;
    for base in inventory {
        let count = 1 + base.variants.len();
        match base.arch.as_deref() {
            Some("x86_64") => (),
            Some("x86") => {
                x86 += count;
                continue;
            }
            Some(_) => continue,
            None => return Err(format!("{}: missing arch in layout inventory", base.board)),
        }
        targets.push(base.board.clone());
        targets.extend(base.variants.keys().cloned());
        variants += base.variants.len();
    }
    if targets.is_empty() {
        return Err("no x86_64 boards discovered".into());
    }
    println!(
        "x86_64: {} targets including {variants} variants; {x86} x86-32 targets out of scope",
        targets.len()
    );
    Ok(targets)
}

pub(super) fn check_plans(root: &Path) -> Result<(), String> {
    let inventory = board_manifest::discover(root)?;
    let targets = layout_targets(&inventory)?;
    let mut cases = 0;
    let mut images = 0;
    let mut failures = Vec::new();
    for id in &targets {
        let board = board_manifest::find_in(&inventory, id)?;
        match check_board(root, &board) {
            Ok((n, bootable)) => {
                cases += n;
                images += bootable;
            }
            Err(e) => failures.push(format!("{id}: {}", e.replace('\n', &format!("\n{id}: ")))),
        }
    }
    println!(
        "{}/{} targets passed, {images} bootable images, {cases} payload/entry combinations with plain, ro-a and ro-a-b",
        targets.len() - failures.len(),
        targets.len()
    );
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("\n"))
    }
}

/// CI links the default payload. With real vendor inputs build the production
/// payload unless even a plain image doesn't support it.
pub fn release_plan(
    root: &Path,
    board: &BoardManifest,
    blobs: Option<&Path>,
) -> Result<Resolved, String> {
    let source = load_profile(root, board)?;
    let mut selection = PlanArgs::default().selection(None);
    if board.arch.as_deref() == Some("x86_64")
        && let Some(dir) = blobs
    {
        if packs_donor(&source) {
            let path = dir.join(&board.board);
            if !path.is_dir() {
                return Err(format!("missing vendor blobs directory {}", path.display()));
            }
            selection.set_option(BLOBS, path.display().to_string());
        }
        selection.payload = Some(PayloadChoice::Uefi.as_str().into());
        match Resolved::try_load_with_profile(root, board, &source, selection.clone()) {
            Ok(plain) if plain.payload() == PayloadChoice::Uefi.as_str() => return Ok(plain),
            Ok(plain) => return Err(format!("requested UEFI, got {}", plain.payload())),
            Err(PlanError::UnsupportedPayload(reason)) => {
                eprintln!(
                    "{}: plain UEFI unavailable ({reason}); testing default payload",
                    board.board
                );
                selection.payload = None;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Resolved::try_load_with_profile(root, board, &source, selection).map_err(|e| e.to_string())
}

/// Use the same post-link layout selection as a published bundle. A missing
/// vendor directory is only optional in the link-only CI job.
pub fn check_release_layouts(
    root: &Path,
    board: &BoardManifest,
    plain: &Resolved,
    build: &BuildResult,
    blobs: Option<&Path>,
) -> Result<String, String> {
    if plain.plan.platform != Platform::X86_64 {
        return Ok("Not x86_64".into());
    }
    if blobs.is_none()
        && (packs_donor(&load_profile(root, board)?) || plain.plan.ffs_assembly()?.fsp.is_some())
    {
        return Ok("Link only: needs --layout-blobs".into());
    }
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let files = HostFiles {
        blobs: blobs.map(|dir| dir.join(&board.board)),
    };
    let smm_images = build
        .artifacts
        .iter()
        .filter_map(|(unit, artifacts)| Some((unit.clone(), artifacts.get("image")?.clone())))
        .collect();
    let inputs = plain.validate_inputs(&board.dir, &Default::default())?;
    let check = |layout: SlotLayoutKind| -> Result<String, ImageError> {
        let plan = plain
            .plan
            .clone()
            .place(layout)
            .map_err(|e| e.to_string())?;
        compare(&plain.plan, &plan, layout)?;
        let output = image_steps::execute(
            &plan,
            &ImageContext {
                files: &files,
                workspace_root: root,
                board_dir: &board.dir,
                board_name: &board.board,
                stages: &build.stages,
                smm_images: &smm_images,
                output_dir: &dir.path().join(layout.name()),
                inputs: &inputs,
                payload_files: &[],
                signing_key: None,
                mode: Default::default(),
                settings: &Default::default(),
            },
        )?;
        let (step, _) = plan.ffs_step().ok_or("missing FFS")?;
        let ffs = fs::read(output.artifacts.get(step).ok_or("missing FFS output")?)
            .map_err(|e| e.to_string())?;
        let flash = fs::read(output.image).map_err(|e| e.to_string())?;
        check_image(&plan, &flash, &ffs)?;
        let capacity = plan.slot_layout().and_then(|slots| slots.extent(Slot::A));
        Ok(match capacity {
            Some(slot) => format!("{} B FFS / {} B per slot", ffs.len(), slot.size),
            None => format!("{} B FFS", ffs.len()),
        })
    };
    // A real, signed slot can outgrow a chip. This is not a successful
    // packing and must never excuse a failure to build the plain flash.
    let mut failed = false;
    let report = [Plain, RoA, RoAB]
        .map(|layout| {
            let detail = match (layout, check(layout)) {
                (_, Ok(detail)) => detail,
                (RoA | RoAB, Err(e @ ImageError::SlotCapacity { .. })) => {
                    format!("does not fit: {e}")
                }
                (_, Err(e)) => {
                    failed = true;
                    format!("FAIL {e}")
                }
            };
            format!("{}: {detail}", layout.name())
        })
        .join("; ");
    if failed { Err(report) } else { Ok(report) }
}

fn check_image(plan: &BuildPlan, flash: &[u8], ffs: &[u8]) -> Result<(), String> {
    if ffs.is_empty() {
        return Err("empty FFS".into());
    }
    match plan.images.last().map(|step| &step.operation) {
        Some(ImageOperation::X86Flash(op)) => {
            let X86FlashKind::PrologBody {
                size,
                ffs_offset,
                config,
                ..
            } = &op.kind
            else {
                return Err("expected a split x86_64 flash".into());
            };
            let offset = PROLOG_CONFIG_ADDR
                .checked_sub((1u64 << 32) - size)
                .ok_or("prolog outside flash")?;
            let cfg = flash
                .get(offset as usize..)
                .and_then(|bytes| bytes.get(..PROLOG_CONFIG_SIZE))
                .and_then(PrologConfig::parse)
                .ok_or("missing or invalid prolog config")?;
            if cfg.flash_size.get() != *size
                || *size != flash.len() as u64
                || cfg.region_base.get() - cfg.flash_base.get() != *ffs_offset
                || cfg.region_size.get() != config.region_size
                || SlotLayout::from_prolog(&cfg) != plan.slot_layout()
            {
                return Err("prolog geometry differs from the requested plan".into());
            }
            check_copies(flash, ffs, *ffs_offset as usize, plan.slot_layout())
        }
        Some(ImageOperation::AmdEfs(halves)) => {
            let mut rest = flash;
            for (index, half) in halves.iter().enumerate() {
                let (image, next) =
                    rest.split_at_checked(half.flash_size as usize)
                        .ok_or_else(|| {
                            format!(
                                "missing complete flash half {index}: expected {} bytes, found {}",
                                half.flash_size,
                                rest.len()
                            )
                        })?;
                let ro = half.ffs.as_ref().ok_or("missing RO window")?;
                check_copies(
                    image,
                    ffs,
                    ro.offset as usize,
                    half.slots.map(X86SlotLayout::to_slot_layout),
                )
                .map_err(|e| format!("half {index}: {e}"))?;
                rest = next;
            }
            if !rest.is_empty() {
                return Err("trailing bytes after last flash half".into());
            }
            Ok(())
        }
        _ => Err("missing flash image".into()),
    }
}

fn check_copies(
    flash: &[u8],
    ffs: &[u8],
    ro: usize,
    layout: Option<SlotLayout>,
) -> Result<(), String> {
    if flash.get(ro..).and_then(|bytes| bytes.get(..ffs.len())) != Some(ffs) {
        return Err("RO differs from the assembled FFS".into());
    }
    let Some(layout) = layout else { return Ok(()) };
    layout
        .validate(u32::try_from(ro).map_err(|_| "RO offset overflow")?)
        .map_err(|e| format!("invalid slots: {e:?}"))?;
    if !mark::place_is_erased(ffs) {
        return Err("FFS already marked".into());
    }
    let root = &ffs[..ROOT_SIZE];
    Root::parse(root).map_err(|e| format!("invalid slot root: {e:?}"))?;
    let digest = fstart_crypto::digest::hash_sha256(root);
    for slot in [Slot::A, Slot::B] {
        let Some(extent) = layout.extent(slot) else {
            continue;
        };
        if ffs.len() > extent.size as usize {
            return Err(format!(
                "{} needs {} bytes, {} available",
                slot.name(),
                ffs.len(),
                extent.size
            ));
        }
        let bytes = &flash[extent.offset as usize..][..ffs.len()];
        let marks: &[u8; MARKS_SIZE] = bytes[MARKS_OFFSET..][..MARKS_SIZE]
            .try_into()
            .expect("mark area");
        if mark::counter(marks, &digest) != Some(1)
            || bytes[..MARKS_OFFSET] != ffs[..MARKS_OFFSET]
            || bytes[MARKS_OFFSET + MARK_SIZE..] != ffs[MARKS_OFFSET + MARK_SIZE..]
        {
            return Err(format!(
                "{} is not the assembled FFS with one valid mark",
                slot.name()
            ));
        }
    }
    Ok(())
}
