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
            bios_directory: self.bios_directory,
            reset_size: layout.image.size as u32,
            reset_destination: layout.image.base,
            apob_destination: self.apob_destination,
            // Entry 0x6B is only for a PSP verstage.
            shared_memory: None,
            psp: self.source.psp,
            ab: None,
        };
        assembly.validate()?;
        let mut steps: Vec<ImageStep> = ffs.map(ImageStep::from).into_iter().collect();
        steps.push(ImageStep::new(
            "flash",
            ImageOperation::AmdEfs(Box::new(assembly)),
        ));
        Ok(steps)
    }

    /// The composed single-half RO/A/B flash (Siena or Zeppelin): an RW-slot
    /// FFS step, `SLOT_STATE`/`RW_A`/`RW_B`, shared NVRAM (`0xf4_0000..0xf8_0000`),
    /// and the immutable 512 KiB `ro` selector stage at `0xf8_0000..0x100_0000`.
    pub(super) fn ab_images(
        &self,
        host: &Host,
        selection: &BuildSelection,
        options: &HostOptions,
        ffs: impl FnOnce(Option<MicrocodeConfig>) -> FfsAssembly,
        board_apcb: &impl Fn(crate::board::SocId) -> fstart_image_build::amd::apcb::ApcbOverlay,
    ) -> Result<Vec<ImageStep>, String> {
        use crate::ab::{
            AB_NVRAM_OFFSET, AB_NVRAM_SIZE, AB_RO_DRAM_BASE, AB_RO_FLASH_OFFSET, AB_RO_SIZE,
            SIENA_AB_SLOT_A_OFFSET, SIENA_AB_SLOT_SIZE, ZEPPELIN_AB_RO_DRAM_BASE,
            ZEPPELIN_AB_SLOT_A_OFFSET, ZEPPELIN_AB_SLOT_SIZE,
            host::{siena_slot_layout, zeppelin_slot_layout},
        };
        use crate::rs::Variant;
        use crate::soc::Init;

        let (slot_a_offset, slot_size, ro_dram_base, slot_layout) = match self.soc {
            s if s == crate::siena::Dense::NAME => (
                SIENA_AB_SLOT_A_OFFSET,
                SIENA_AB_SLOT_SIZE,
                AB_RO_DRAM_BASE,
                siena_slot_layout(),
            ),
            s if s == crate::zeppelin::Zeppelin::NAME => (
                ZEPPELIN_AB_SLOT_A_OFFSET,
                ZEPPELIN_AB_SLOT_SIZE,
                ZEPPELIN_AB_RO_DRAM_BASE,
                zeppelin_slot_layout(),
            ),
            other => {
                return Err(format!(
                    "{}: single-half AMD A/B firmware updates are not supported on {}",
                    host.name, other
                ));
            }
        };

        let layout = &host.layout;
        let packed = self.packed(host, selection, options, board_apcb)?;
        let microcode = packed.as_ref().map(microcode).transpose()?.flatten();
        let mut ffs = ffs(microcode);
        if let Some(packed) = &packed {
            ffs.file_assets = packed.files.assets.clone();
        }
        let flash_size = layout.flash.size as u32;
        let Some(packed) = packed else {
            return Ok(std::vec![ffs.into()]);
        };
        let firmware = Firmware::Packed {
            files: packed.files,
            reset_offset: Some(AB_RO_FLASH_OFFSET),
        };
        let assembly = AmdAssembly {
            firmware,
            ffs: Some(FfsWindow {
                step: ImageStep::FFS.into(),
                offset: slot_a_offset,
                size: slot_size,
            }),
            nvram: Some(fstart_image_build::amd::FlashRegion {
                offset: AB_NVRAM_OFFSET,
                size: AB_NVRAM_SIZE,
            }),
            stage_unit: super::RO_UNIT.into(),
            flash_size,
            bios_directory: self.bios_directory,
            reset_size: AB_RO_SIZE,
            reset_destination: ro_dram_base,
            apob_destination: self.apob_destination,
            shared_memory: None,
            psp: self.source.psp,
            ab: Some(slot_layout),
        };
        assembly.validate()?;
        Ok(std::vec![
            ffs.into(),
            ImageStep::new("flash", ImageOperation::AmdEfs(Box::new(assembly))),
        ])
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
        if soc.bios_directory != self.bios_directory {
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
/// files of the SoC's blob table, if it names any.
fn microcode(packed: &blobs::Resolved) -> Result<Option<MicrocodeConfig>, String> {
    if packed.microcode.is_empty() {
        return Ok(None);
    }
    let mut files = heapless::Vec::new();
    for file in &packed.microcode {
        files
            .push(bounded(file)?)
            .map_err(|_| "too many microcode files")?;
    }
    Ok(Some(MicrocodeConfig::Amd(AmdMicrocodeConfig { files })))
}
