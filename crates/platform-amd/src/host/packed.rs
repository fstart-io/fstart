// SPDX-License-Identifier: MIT OR Apache-2.0
//! A flash with the PSP firmware of the board's SoCs, packed from the SoCs'
//! and the board's blob tables (`--blobs`, or the blobs `--donor` extracts
//! from a vendor image): a 16 MiB half per SoC ([`Half`]), so one half for a
//! board of one SoC. The FFS is the window of the halves' layouts, the same
//! in each.
extern crate std;
use super::{Host, bounded};
use crate::HostOptions;
use crate::layout::Layout;
use fstart_amdfw_format::efs::BiosDirectorySlot;
use fstart_core::board::{AmdMicrocodeConfig, MicrocodeConfig};
use fstart_image_build::{
    amd::{
        assembly::{AmdAssembly, FfsWindow, Firmware, PspOptions},
        blobs,
        halved_flash::FlashHalf,
    },
    build_plan::{FfsAssembly, ImageOperation, ImageStep},
    files::BLOBS_DIR,
    plan::BuildSelection,
};
use std::{format, path::Path, string::String, vec::Vec};

/// How the PSP firmware packed from the files of the SoC's and the board's
/// blob tables ([`blobs`]) makes the image: the PSP partition, the reset
/// image at `reset_offset` and the layout's FFS.
#[derive(Clone, Copy)]
pub struct Source {
    pub reset_offset: u32,
    pub psp: PspOptions,
}

/// The half of one SoC.
pub struct Half {
    /// The SoC's blob table (`[package.metadata.fstart.amd.<soc>]`).
    pub soc: &'static str,
    /// The unit of the stage its PSP starts.
    pub stage: String,
    pub layout: Layout,
    /// Where the PSP finds the BIOS directory.
    pub bios_directory: BiosDirectorySlot,
    /// Where the PSP writes the APOB.
    pub apob_destination: u64,
    pub source: Source,
}

/// The image steps of `halves`: the FFS `ffs` builds with the microcode it
/// carries, then the flash with the PSP firmware and the reset images.
/// Without blobs, just the FFS.
pub(super) fn images(
    halves: &[Half],
    host: &Host,
    selection: &BuildSelection,
    options: &HostOptions,
    board_apcb: &impl Fn(crate::board::SocId) -> fstart_image_build::amd::apcb::ApcbOverlay,
    ffs: impl FnOnce(Option<MicrocodeConfig>, bool) -> Option<FfsAssembly>,
) -> Result<Vec<ImageStep>, String> {
    let packed = match options.blobs {
        Some(_) => packed(halves, host, selection, board_apcb)?,
        None => Vec::new(),
    };
    let mut ffs = ffs(microcode(&packed)?, true);
    // The video BIOSes of the SoCs' blob tables go into the FFS.
    if let Some(ffs) = &mut ffs {
        ffs.file_assets = (packed.iter())
            .flat_map(|packed| packed.files.assets.iter().cloned())
            .collect();
    }
    let has_ffs = ffs.is_some();
    let mut steps: Vec<ImageStep> = ffs.map(ImageStep::from).into_iter().collect();
    if packed.is_empty() {
        return Ok(steps);
    }
    let nvram = match host.option_store {
        Some(fstart_image_build::options::OptionStore::Varstore { offset, size }) => {
            Some(fstart_image_build::amd::FlashRegion { offset, size })
        }
        _ => None,
    };
    let assemblies = (halves.iter().zip(packed))
        .map(|(half, packed)| {
            let layout = &half.layout;
            AmdAssembly {
                firmware: Firmware::Packed {
                    files: packed.files,
                    reset_offset: Some(half.source.reset_offset),
                },
                ffs: layout.ffs.filter(|_| has_ffs).map(|window| FfsWindow {
                    step: ImageStep::FFS.into(),
                    offset: (window.base - layout.flash.base) as u32,
                    size: window.size as u32,
                }),
                nvram,
                stage_unit: half.stage.clone(),
                flash_size: layout.flash.size as u32,
                bios_directory: half.bios_directory.into(),
                reset_size: layout.image.size as u32,
                reset_destination: layout.image.base,
                apob_destination: half.apob_destination,
                // Entry 0x6B is only for a PSP verstage.
                shared_memory: None,
                psp: half.source.psp,
            }
        })
        .collect();
    steps.push(ImageStep::new("flash", ImageOperation::AmdEfs(assemblies)));
    Ok(steps)
}

/// The files of each of `halves`: the SoC's blob table
/// (`[package.metadata.fstart.amd.<soc>]` of this crate) and the board's
/// (`[package.metadata.fstart.amd]`) in the build's blob directory, as the
/// plan names it ([`BLOBS_DIR`]).
fn packed(
    halves: &[Half],
    host: &Host,
    selection: &BuildSelection,
    board_apcb: &impl Fn(crate::board::SocId) -> fstart_image_build::amd::apcb::ApcbOverlay,
) -> Result<Vec<blobs::Resolved>, String> {
    let tables = &selection.manifests;
    let inventory = blobs::tables(&tables.board, &tables.platform)?;
    if inventory.len() != halves.len() {
        return Err(format!(
            "{} needs one firmware inventory per SoC",
            host.name
        ));
    }
    let name = tables.board["board"]
        .as_str()
        .ok_or("the board table has no board name")?;
    (halves.iter().zip([FlashHalf::Lower, FlashHalf::Upper]))
        .map(|(half, position)| {
            let soc_name = half.soc;
            let (soc, board) = (inventory.iter())
                .find(|(_, board)| board.soc == soc_name)
                .ok_or_else(|| format!("the board has no {soc_name} firmware table"))?;
            if soc.bios_directory != half.bios_directory.into() {
                return Err(format!("the {soc_name} table names another BIOS directory"));
            }
            if board.donor_half.is_some_and(|donor| donor != position) {
                return Err(format!("the {soc_name} donor half is not the image's"));
            }
            if (board.apob_destination.or(soc.apob_destination))
                .is_some_and(|apob| apob != half.apob_destination)
            {
                return Err(format!(
                    "the {soc_name} table places the APOB away from the layout's"
                ));
            }
            let flash_size = half.layout.flash.size as u32;
            let mut resolved = blobs::resolve(soc, board, name, Path::new(BLOBS_DIR), flash_size)?;
            if let Some(soc_id) = crate::board::SocId::from_name(soc_name) {
                let mut overlay = board_apcb(soc_id);
                overlay.merge(resolved.files.apcb_overlay);
                resolved.files.apcb_overlay = overlay;
            }
            Ok(resolved)
        })
        .collect()
}

/// The microcode patches the FFS carries for the CPU driver: the microcode
/// files of each SoC's blob table, or else the BIOS directory's `0x66`
/// entries declared by the board's inline firmware inventory.
pub(super) fn microcode(packed: &[blobs::Resolved]) -> Result<Option<MicrocodeConfig>, String> {
    let mut files = heapless::Vec::new();
    for packed in packed {
        let entries = (packed.files.bios.iter())
            .filter(|f| {
                packed.microcode.is_empty()
                    && f.key.kind == fstart_amdfw_format::directory::bios::MICROCODE
            })
            .map(|f| &f.path);
        for file in packed.microcode.iter().chain(entries) {
            files
                .push(bounded(file)?)
                .map_err(|_| "too many microcode files")?;
        }
    }
    if files.is_empty() {
        return Ok(None);
    }
    Ok(Some(MicrocodeConfig::Amd(AmdMicrocodeConfig { files })))
}
