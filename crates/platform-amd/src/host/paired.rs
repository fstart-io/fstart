// SPDX-License-Identifier: MIT OR Apache-2.0
//! The paired SP5 flash ([`crate::sp5`]): a reset image per half, each
//! linked where the board places it and running its SoC's flow, and one
//! authenticated FFS, which each half carries at the same half-relative
//! offset: the stage finds it in its ROM window whichever half the boot ROM
//! mapped. Unlike the SP3 flash ([`super::dual`]), whose halves repeat one
//! stage, the halves differ in their stage, so the image is a pair of EFS
//! images ([`ImageOperation::AmdEfsPair`]).
use super::{Payload, bounded, ffs_for_layout, linked_stage, smm_unit};
use crate::{HostOptions, board::Board, sp5::Half};
use fstart_core::{
    Platform,
    board::{AmdMicrocodeConfig, MicrocodeConfig},
};
use fstart_image_build::{
    amd::{
        assembly::{AmdAssembly, FfsWindow, Firmware},
        blobs,
        halved_flash::{FlashHalf, HALF_SIZE},
    },
    build_plan::{BuildPlan, ImageOperation, ImageStep, InputFile},
    files::BLOBS_DIR,
    plan::{BuildSelection, PlanError},
};
use std::{boxed::Box, format, path::Path, vec, vec::Vec};

/// The half-relative offset and size of `half`'s settings store.
pub(super) fn store(half: &Half) -> Option<(u32, u32)> {
    let nvram = half.nvram?;
    Some((
        (nvram.base - half.layout.flash.base) as u32,
        nvram.size as u32,
    ))
}

pub(super) fn resolve<B: Board>(
    halves: [Half; 2],
    selection: &BuildSelection,
    options: &HostOptions,
) -> Result<BuildPlan, PlanError> {
    selection.reject_debug()?;
    selection.validate_compiler_files()?;
    if !selection.compiler_files.is_empty() {
        return Err("SP5 takes no compiler inputs".into());
    }
    if B::MAX_CPUS == 0 || B::SOCS != halves.map(|half| half.soc) {
        return Err("invalid SP5 board SoC order or CPU limit".into());
    }
    let payload = Payload::select(selection, &options.x86_linux)?;
    let manifest = &selection.manifests;
    let tables = options
        .blobs
        .as_ref()
        .map(|_| blobs::tables(&manifest.board, &manifest.platform))
        .transpose()?;
    let name = manifest.board["board"]
        .as_str()
        .ok_or("missing board name")?;
    let [lower, upper] = halves;
    let window = lower.layout.ffs.ok_or("missing lower-half FFS window")?;
    if upper.layout.ffs != Some(window) || lower.layout.flash != upper.layout.flash {
        return Err("SP5 reset units must agree on the shared FFS window".into());
    }
    // One store offset for both halves: the plan seeds each with the same
    // settings.
    if lower.nvram != upper.nvram {
        return Err("SP5 halves must agree on the settings store".into());
    }
    let nvram =
        store(&lower).map(|(offset, size)| fstart_image_build::amd::FlashRegion { offset, size });
    let mut units = Vec::new();
    let mut images = Vec::new();
    let mut stages = Vec::new();
    let mut packed = Vec::new();
    let mut patches = heapless::Vec::new();
    // One SMM image for both SoCs, with an entry stub for each CPU of the
    // larger.
    units.push(smm_unit(B::MAX_CPUS));
    for (half, position) in halves.into_iter().zip([FlashHalf::Lower, FlashHalf::Upper]) {
        let soc_name = half.soc.name();
        let unit_name = format!("stage-{soc_name}");
        let mut unit = linked_stage(&unit_name, &half.layout)?;
        unit.features
            .extend(payload.feature(false).map(String::from));
        units.push(unit);
        stages.push(unit_name.clone());
        if let Some(tables) = &tables {
            let (soc, board) = tables
                .iter()
                .find(|(_, board)| board.soc == soc_name)
                .ok_or_else(|| format!("missing {soc_name} firmware inventory"))?;
            if board.donor_half != Some(position)
                || half.layout.flash.size != HALF_SIZE as u64
                || board.apob_destination.or(soc.apob_destination) != Some(half.apob.base)
            {
                return Err(format!(
                    "{soc_name} firmware inventory disagrees with the handoff layout"
                )
                .into());
            }
            let flash_size = HALF_SIZE as u32;
            let reset_size = u32::try_from(half.layout.image.size).map_err(|_| "SP5 reset size")?;
            let mut files =
                blobs::resolve(soc, board, name, Path::new(BLOBS_DIR), flash_size)?.files;
            let mut overlay = super::board_apcb_overlay::<B>(half.soc, true);
            overlay.merge(files.apcb_overlay);
            files.apcb_overlay = overlay;
            // Both SoCs' patches go into the one FFS.
            for patch in files
                .bios
                .iter()
                .filter(|f| f.key.kind == fstart_amdfw_format::directory::bios::MICROCODE)
            {
                patches
                    .push(bounded(&patch.path)?)
                    .map_err(|_| "too many SP5 microcode patches")?;
            }
            packed.push(AmdAssembly {
                firmware: Firmware::Packed {
                    files,
                    reset_offset: flash_size.checked_sub(reset_size),
                },
                ffs: Some(FfsWindow {
                    step: ImageStep::FFS.into(),
                    offset: (window.base - half.layout.flash.base) as u32,
                    size: window.size as u32,
                }),
                nvram,
                stage_unit: unit_name,
                flash_size,
                bios_directory: soc.bios_directory,
                reset_size,
                reset_destination: half.layout.image.base,
                apob_destination: half.apob.base,
                shared_memory: None,
                psp: Default::default(),
            });
        }
    }
    let mut inputs = vec![];
    let config = payload.config(&options.x86_linux)?;
    if payload == Payload::Linux {
        inputs.push(InputFile {
            name: "kernel".into(),
            default: None,
            capacity: window.size,
        });
    }
    let microcode = (!patches.is_empty())
        .then_some(MicrocodeConfig::Amd(AmdMicrocodeConfig { files: patches }));
    // The SMM image must fit the smaller TSEG of the two SoCs.
    let tseg_size = crate::rs::TSEG_SIZE.min(crate::turin::TSEG_SIZE);
    images.push(
        ffs_for_layout(
            &lower.layout,
            B::MAX_CPUS,
            tseg_size.into(),
            window,
            payload,
            config,
            microcode,
            true,
        )
        .into(),
    );
    if tables.is_some() {
        let pair = packed
            .try_into()
            .map_err(|_| "SP5 needs both firmware inventories")?;
        images.push(ImageStep::new(
            "flash",
            ImageOperation::AmdEfsPair(Box::new(pair)),
        ));
    }
    let plan = BuildPlan {
        payload: payload.name().into(),
        platform: Platform::X86_64,
        stages,
        images,
        inputs,
        run: None,
        options: Default::default(),
        units,
    };
    plan.validate_compiler_selections(selection)?;
    Ok(plan)
}
