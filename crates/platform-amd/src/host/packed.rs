// SPDX-License-Identifier: MIT OR Apache-2.0
//! A flash with the PSP firmware of the board's SoCs, packed from the SoCs'
//! and the board's blob tables (`--blobs`, or the blobs `--donor` extracts
//! from a vendor image): a 16 MiB half per SoC ([`Half`]), so one half for a
//! board of one SoC. The FFS is the window of the halves' layouts, the same
//! in each.
extern crate std;
use super::{Host, bounded};
use crate::HostOptions;
use crate::layout::{Layout, Region};
use fstart_amdfw_format::efs::BiosDirectorySlot;
use fstart_core::FirmwareImagePolicy;
use fstart_core::board::{AmdMicrocodeConfig, MicrocodeConfig};
use fstart_image_build::{
    amd::{
        assembly::{AmdAssembly, FfsWindow, Firmware, PspFiles, PspOptions},
        blobs,
        halves::FlashHalf,
    },
    build_plan::{BootstrapRole, FfsAssembly, ImageOperation, ImageStep},
    files::BLOBS_DIR,
    plan::BuildSelection,
    x86_flash::{SlotLayoutKind, X86SlotLayout, compute_slot_layout},
};
use std::{format, path::Path, string::String, vec, vec::Vec};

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
    /// Where the PSP writes the APOB. `None`: where the blob tables say.
    pub apob_destination: Option<u64>,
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
    let files = || packed.iter().map(|(files, _)| files);
    // Without a flash the FFS has no slots to go into.
    let slots = slots(host.layout(), options)?.filter(|_| !packed.is_empty());
    let mut ffs = ffs(microcode(files())?, slots.is_none());
    if let Some(ffs) = &mut ffs {
        // The video BIOSes of the SoCs' blob tables go into the FFS.
        ffs.file_assets = files().flat_map(|f| f.assets.iter().cloned()).collect();
        if let Some((_, ro)) = slots {
            // The same FFS goes into RO's region and every slot.
            ffs.build.firmware_image = FirmwareImagePolicy::memory_mapped(ro.base, ro.size);
            ffs.stages[0].compression = crate::compression::STAGE;
            ffs.bootstrap = vec![(halves[0].stage.clone(), BootstrapRole::Mainstage)];
        }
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
        .map(|(half, (files, apob_destination))| {
            let layout = &half.layout;
            let window = slots.map_or(layout.ffs, |(_, ro)| Some(ro));
            AmdAssembly {
                firmware: Firmware::Packed {
                    files,
                    reset_offset: Some(half.source.reset_offset),
                },
                ffs: window.filter(|_| has_ffs).map(|window| FfsWindow {
                    step: ImageStep::FFS.into(),
                    offset: (window.base - layout.flash.base) as u32,
                    size: window.size as u32,
                }),
                slots: slots.map(|(slots, _)| slots),
                nvram,
                stage_unit: half.stage.clone(),
                flash_size: layout.flash.size as u32,
                bios_directory: half.bios_directory.into(),
                reset_size: layout.image.size as u32,
                reset_destination: layout.image.base,
                slot_workspace: layout.workspace().size,
                apob_destination,
                // Entry 0x6B is only for a PSP verstage.
                shared_memory: None,
                psp: half.source.psp,
            }
        })
        .collect();
    steps.push(ImageStep::new("flash", ImageOperation::AmdEfs(assemblies)));
    Ok(steps)
}

/// The slots of `--option layout=` in the FFS window of `layout`, and what of
/// the window is left for RO's FFS.
fn slots(
    layout: &Layout,
    options: &HostOptions,
) -> Result<Option<(X86SlotLayout, Region)>, String> {
    let kind = SlotLayoutKind::from_option(options.layout.as_deref())?;
    let Some(window) = layout.ffs else {
        return Ok(None);
    };
    let above = layout.flash.end() - window.end();
    let offset = (window.base - layout.flash.base) as u32;
    let computed = compute_slot_layout(layout.flash.size, above, offset, kind)?;
    Ok(computed.slot_layout.map(|slots| {
        let ro = layout.flash.base + computed.ro_offset;
        (slots, Region::new(ro, window.end() - ro))
    }))
}

/// The files of each of `halves` and where its PSP writes the APOB: the SoC's
/// blob table (`[package.metadata.fstart.amd.<soc>]` of this crate) and the
/// board's (`[package.metadata.fstart.amd]`) in the build's blob directory, as
/// the plan names it ([`BLOBS_DIR`]).
fn packed(
    halves: &[Half],
    host: &Host,
    selection: &BuildSelection,
    board_apcb: &impl Fn(crate::board::SocId) -> fstart_image_build::amd::apcb::ApcbOverlay,
) -> Result<Vec<(PspFiles, u64)>, String> {
    let tables = &selection.manifests;
    let inventory = blobs::tables(&tables.board, &tables.platform)?;
    if inventory.len() != halves.len() {
        let name = host.name;
        return Err(format!("{name} needs one firmware inventory per SoC"));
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
            let table = board.apob_destination.or(soc.apob_destination);
            let apob = (half.apob_destination.or(table))
                .ok_or_else(|| format!("the {soc_name} table has no APOB destination"))?;
            if table.is_some_and(|table| table != apob) {
                return Err(format!("the {soc_name} table moves the layout's APOB"));
            }
            let flash_size = half.layout.flash.size as u32;
            let mut files =
                blobs::resolve(soc, board, name, Path::new(BLOBS_DIR), flash_size)?.files;
            if let Some(soc_id) = crate::board::SocId::from_name(soc_name) {
                let mut overlay = board_apcb(soc_id);
                overlay.merge(files.apcb_overlay);
                files.apcb_overlay = overlay;
            }
            Ok((files, apob))
        })
        .collect()
}

/// The microcode patches of `packed` the FFS carries for the CPU driver.
pub(super) fn microcode<'a>(
    packed: impl IntoIterator<Item = &'a PspFiles>,
) -> Result<Option<MicrocodeConfig>, String> {
    let mut files = heapless::Vec::new();
    for file in packed.into_iter().flat_map(PspFiles::cpu_microcode) {
        files
            .push(bounded(file)?)
            .map_err(|_| "too many microcode files")?;
    }
    Ok((!files.is_empty()).then_some(MicrocodeConfig::Amd(AmdMicrocodeConfig { files })))
}
