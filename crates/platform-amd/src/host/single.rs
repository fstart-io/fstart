// SPDX-License-Identifier: MIT OR Apache-2.0
//! One 16 MiB flash image with the PSP firmware of one SoC, packed from the
//! SoC's and the board's blob tables (`--blobs`, or the blobs `--donor`
//! extracts from a vendor image). The stage is the reset image; the FFS is
//! the layout's window.
extern crate std;
use super::{Host, bounded};
use crate::HostOptions;
use fstart_amdfw_format::efs::BiosDirectorySlot;
use fstart_core::board::{AmdMicrocodeConfig, MicrocodeConfig};
use fstart_image_build::{
    amd::{
        assembly::{AmdAssembly, FfsWindow, Firmware, PspOptions},
        blobs,
    },
    build_plan::{FfsAssembly, ImageOperation, ImageStep},
    files::BLOBS_DIR,
    plan::BuildSelection,
};
use std::{boxed::Box, format, path::Path, string::String, vec::Vec};

/// How the PSP firmware packed from the files of the SoC's and the board's
/// blob tables ([`blobs`]) makes the image. With `reset_offset`, a whole
/// native image: the PSP partition, the reset image at that flash offset
/// and the layout's FFS.
#[derive(Clone, Copy)]
pub struct Source {
    pub reset_offset: Option<u32>,
    pub psp: PspOptions,
}

/// The image of one SoC.
pub struct Image {
    /// The SoC's blob table (`[package.metadata.fstart.amd.<soc>]`).
    pub soc: &'static str,
    /// Where the PSP finds the BIOS directory.
    pub bios_directory: BiosDirectorySlot,
    /// Where the PSP writes the APOB.
    pub apob_destination: u64,
    pub source: Source,
}

impl Image {
    /// The image steps: the FFS `ffs` builds with the microcode it
    /// carries, then the flash with the PSP firmware and the reset image.
    /// Without blobs, just the FFS.
    pub(super) fn images(
        &self,
        host: &Host,
        selection: &BuildSelection,
        options: &HostOptions,
        board_apcb: &impl Fn(crate::board::SocId) -> fstart_image_build::amd::apcb::ApcbOverlay,
        ffs: impl FnOnce(Option<MicrocodeConfig>, bool) -> Option<FfsAssembly>,
    ) -> Result<Vec<ImageStep>, String> {
        let layout = &host.layout;
        let packed = self.packed(host, selection, options, board_apcb)?;
        let microcode = packed.as_ref().map(microcode).transpose()?.flatten();
        let mut ffs = ffs(microcode, true);
        // The video BIOSes of the SoC's blob table go into the FFS.
        if let (Some(ffs), Some(packed)) = (&mut ffs, &packed) {
            ffs.file_assets = packed.files.assets.clone();
        }
        let slots = super::slots(
            layout,
            options.layout.as_deref(),
            ffs.as_mut(),
            &[super::STAGE_UNIT],
        )?;
        let flash_size = layout.flash.size as u32;
        let Some(packed) = packed else {
            return Ok(ffs.map(ImageStep::from).into_iter().collect());
        };
        let firmware = Firmware::Packed {
            files: packed.files,
            reset_offset: self.source.reset_offset,
        };
        let assembly = AmdAssembly {
            firmware,
            ffs: ffs.as_ref().zip(layout.ffs).map(|(_, window)| FfsWindow {
                step: ImageStep::FFS.into(),
                offset: (window.base - layout.flash.base) as u32,
                size: window.size as u32,
            }),
            nvram: match host.option_store {
                Some(fstart_image_build::options::OptionStore::Varstore { offset, size }) => {
                    Some(fstart_image_build::amd::FlashRegion { offset, size })
                }
                _ => None,
            },
            stage_unit: super::STAGE_UNIT.into(),
            flash_size,
            bios_directory: self.bios_directory.into(),
            reset_size: layout.image.size as u32,
            reset_destination: layout.image.base,
            apob_destination: self.apob_destination,
            // Entry 0x6B is only for a PSP verstage.
            shared_memory: None,
            psp: self.source.psp,
            slots,
            part: None,
        };
        assembly.validate()?;
        let mut steps: Vec<ImageStep> = ffs.map(ImageStep::from).into_iter().collect();
        steps.push(ImageStep::new(
            "flash",
            ImageOperation::AmdEfs(Box::new(assembly)),
        ));
        Ok(steps)
    }

    /// The files of a packed image: the SoC's blob table
    /// (`[package.metadata.fstart.amd.<soc>]` of this crate) and the board's
    /// (`[package.metadata.fstart.amd]`) in the build's blob directory, as
    /// the plan names it ([`BLOBS_DIR`]). None without a blob directory.
    fn packed(
        &self,
        host: &Host,
        selection: &BuildSelection,
        options: &HostOptions,
        board_apcb: &impl Fn(crate::board::SocId) -> fstart_image_build::amd::apcb::ApcbOverlay,
    ) -> Result<Option<blobs::Resolved>, String> {
        if options.blobs.is_none() {
            return Ok(None);
        }
        let tables = &selection.manifests;
        let inventory = blobs::tables(&tables.board, &tables.platform)?;
        let [(soc, board)] = inventory.as_slice() else {
            return Err("a single AMD image needs exactly one firmware inventory".into());
        };
        if board.apob_destination.is_some() {
            return Err(format!("{} places the APOB itself", host.name));
        }
        if board.soc != self.soc {
            return Err(format!(
                "the board's AMD firmware is for {}, not {}",
                board.soc, self.soc
            ));
        }
        if soc.bios_directory != self.bios_directory.into() {
            return Err("the SoC's blob table names another BIOS directory".into());
        }
        let name = tables.board["board"]
            .as_str()
            .ok_or("the board table has no board name")?;
        let mut resolved = blobs::resolve(
            soc,
            board,
            name,
            Path::new(BLOBS_DIR),
            host.layout.flash.size as u32,
        )?;
        if let Some(soc_id) = crate::board::SocId::from_name(self.soc) {
            let mut overlay = board_apcb(soc_id);
            overlay.merge(resolved.files.apcb_overlay);
            resolved.files.apcb_overlay = overlay;
        }
        Ok(Some(resolved))
    }
}

/// The microcode patches the FFS carries for the CPU driver: the microcode
/// files of the SoC's blob table, or else the BIOS directory's `0x66`
/// entries declared by the board's inline firmware inventory.
pub(super) fn microcode(packed: &blobs::Resolved) -> Result<Option<MicrocodeConfig>, String> {
    let mut files = heapless::Vec::new();
    if !packed.microcode.is_empty() {
        for file in &packed.microcode {
            files
                .push(bounded(file)?)
                .map_err(|_| "too many microcode files")?;
        }
    } else {
        for patch in packed
            .files
            .bios
            .iter()
            .filter(|f| f.key.kind == fstart_amdfw_format::directory::bios::MICROCODE)
        {
            files
                .push(bounded(&patch.path)?)
                .map_err(|_| "too many microcode files")?;
        }
    }
    if files.is_empty() {
        return Ok(None);
    }
    Ok(Some(MicrocodeConfig::Amd(AmdMicrocodeConfig { files })))
}
