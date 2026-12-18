// SPDX-License-Identifier: MIT OR Apache-2.0
//! A flash image with a vendor image's PSP firmware kept byte for byte
//! ([`fstart_image_build::amd::vendor`]), for a SoC no packer writes
//! (Phoenix): the vendor image is the SoC blob table's `vendor-image`, the
//! donor itself (`--donor`, or `--blobs` with it). The stage is the reset
//! image at its own flash offset, the FFS in the layout's window.
extern crate std;
use super::Host;
use crate::HostOptions;
use fstart_amdfw_format::efs::BiosDirectorySlot;
use fstart_core::board::MicrocodeConfig;
use fstart_image_build::{
    amd::{
        assembly::{AmdAssembly, FfsWindow, Firmware, PspOptions},
        blobs,
    },
    build_plan::{FfsAssembly, ImageOperation, ImageStep},
    files::BLOBS_DIR,
    plan::BuildSelection,
};
use std::{boxed::Box, format, path::Path, string::ToString, vec::Vec};

/// The image of one SoC with a vendor's PSP firmware.
pub struct Image {
    /// The SoC's blob table (`[package.metadata.fstart.amd.<soc>]`).
    pub soc: &'static str,
    /// Where the PSP finds the BIOS directory.
    pub bios_directory: BiosDirectorySlot,
    /// Where the PSP writes the APOB.
    pub apob_destination: u64,
    /// The flash part's size: the vendor image's.
    pub flash_size: u32,
    /// The stage's flash offset.
    pub reset_offset: u32,
}

impl Image {
    /// The image steps: the FFS `ffs` builds, then the flash of the vendor
    /// image's PSP firmware, the stage and the FFS. Without blobs, just the
    /// FFS.
    pub(super) fn images(
        &self,
        host: &Host,
        selection: &BuildSelection,
        options: &HostOptions,
        ffs: impl FnOnce(Option<MicrocodeConfig>, bool) -> Option<FfsAssembly>,
    ) -> Result<Vec<ImageStep>, String> {
        let layout = &host.layout;
        // The microcode and video BIOSes of the SoC's blob table go into the
        // FFS: the kept PSP firmware doesn't hand them to x86.
        let resolved = match options.blobs {
            Some(_) => Some(self.resolve(host, selection)?),
            None => None,
        };
        let microcode = resolved
            .as_ref()
            .map(super::single::microcode)
            .transpose()?
            .flatten();
        let mut ffs = ffs(microcode, true);
        if let (Some(ffs), Some(resolved)) = (&mut ffs, &resolved) {
            ffs.file_assets = resolved.files.assets.clone();
        }
        let mut steps: Vec<ImageStep> = ffs.iter().cloned().map(ImageStep::from).collect();
        if options.blobs.is_none() {
            return Ok(steps);
        }
        let image = self.vendor_image(host, selection)?;
        let assembly = AmdAssembly {
            firmware: Firmware::Vendor {
                image,
                reset_offset: self.reset_offset,
            },
            ffs: ffs.as_ref().zip(layout.ffs).map(|(_, window)| FfsWindow {
                step: ImageStep::FFS.into(),
                // The x86 view of the flash shows it from its start.
                offset: (window.base - layout.flash.base) as u32,
                size: window.size as u32,
            }),
            nvram: host.option_store.and_then(|store| match store {
                fstart_image_build::options::OptionStore::Varstore { offset, size } => {
                    Some(fstart_image_build::amd::FlashRegion { offset, size })
                }
                _ => None,
            }),
            stage_unit: super::STAGE_UNIT.into(),
            flash_size: self.flash_size,
            bios_directory: self.bios_directory,
            reset_size: layout.image.size as u32,
            reset_destination: layout.image.base,
            apob_destination: self.apob_destination,
            shared_memory: None,
            psp: PspOptions {
                compress_reset: false,
            },
        };
        assembly.validate()?;
        steps.push(ImageStep::new(
            "flash",
            ImageOperation::AmdEfs(Box::new(assembly)),
        ));
        Ok(steps)
    }

    /// The SoC's blob table in the build's blob directory: its microcode
    /// and video BIOS files.
    fn resolve(&self, host: &Host, selection: &BuildSelection) -> Result<blobs::Resolved, String> {
        let tables = &selection.manifests;
        let inventory = blobs::tables(&tables.board, &tables.platform)?;
        let [(soc, board)] = inventory.as_slice() else {
            return Err("a vendor AMD image needs exactly one firmware inventory".into());
        };
        let name = tables.board["board"]
            .as_str()
            .ok_or("the board table has no board name")?;
        blobs::resolve(soc, board, name, Path::new(BLOBS_DIR), self.flash_size)
            .map_err(|e| format!("{}: {e}", host.name))
    }

    /// The vendor image in the build's blob directory, as the SoC's blob
    /// table names it.
    fn vendor_image(&self, host: &Host, selection: &BuildSelection) -> Result<String, String> {
        let tables = &selection.manifests;
        let inventory = blobs::tables(&tables.board, &tables.platform)?;
        let [(soc, board)] = inventory.as_slice() else {
            return Err("a vendor AMD image needs exactly one firmware inventory".into());
        };
        if board.soc != self.soc || soc.bios_directory != self.bios_directory {
            return Err(format!(
                "the board's AMD firmware is for {}, not {}",
                board.soc, self.soc
            ));
        }
        let file = soc
            .vendor_image
            .as_deref()
            .ok_or_else(|| format!("{}'s blob table names no vendor image", host.name))?;
        if file.is_empty() || Path::new(file).is_absolute() || file.contains("..") {
            return Err(format!(
                "blob path {file:?} is not relative to the blob directory"
            ));
        }
        Ok(Path::new(BLOBS_DIR)
            .join(file)
            .to_string_lossy()
            .to_string())
    }
}
