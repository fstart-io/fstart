// SPDX-License-Identifier: MIT OR Apache-2.0
extern crate std;
use super::Host;
use crate::HostOptions;
use fstart_amdfw_format::BiosSource;
use fstart_core::board::MicrocodeConfig;
use fstart_image_build::{
    amd::{
        assembly::{AmdAssembly, Firmware, PspOptions},
        blobs,
    },
    build_plan::{FfsAssembly, ImageOperation, ImageStep},
    files::BLOBS_DIR,
    plan::BuildSelection,
};
use std::{format, path::Path, vec, vec::Vec};

pub struct Image {
    pub layout: crate::layout::Layout,
    pub soc: &'static str,
    pub bios_directory: BiosSource,
    pub apob_destination: u64,
    pub flash: crate::layout::Region,
    pub firmware: crate::layout::Region,
    pub reset_offset: u32,
}

impl Image {
    pub(super) fn images(
        &self,
        host: &Host,
        selection: &BuildSelection,
        options: &HostOptions,
        firmware: &super::FfsWindow,
        ffs: impl FnOnce(Option<MicrocodeConfig>) -> FfsAssembly,
    ) -> Result<Vec<ImageStep>, String> {
        let layout = &self.layout;
        let resolved = match options.blobs {
            Some(_) => Some(self.resolve(host, selection)?),
            None => None,
        };
        let mut ffs = ffs(super::packed::microcode(resolved.iter().map(|r| &r.files))?);
        if let Some(resolved) = &resolved {
            ffs.file_assets = resolved.files.assets.clone();
        }
        let mut steps = vec![ImageStep::from(ffs)];
        let Some(resolved) = resolved else {
            return Ok(steps);
        };
        let image = resolved
            .vendor_image
            .ok_or_else(|| format!("{}'s blob table names no vendor image", host.name))?;
        let assembly = AmdAssembly {
            firmware: Firmware::Vendor {
                image,
                reset_offset: self.reset_offset,
            },
            ffs: Some(firmware.clone()),
            nvram: host.option_store.and_then(|store| match store {
                fstart_image_build::options::OptionStore::Varstore { offset, size } => {
                    Some(fstart_image_build::amd::FlashRegion { offset, size })
                }
                _ => None,
            }),
            slots: None,
            stage_unit: super::STAGE_UNIT.into(),
            flash_size: self.flash.size as u32,
            bios_directory: self.bios_directory,
            reset_size: layout.image.size as u32,
            reset_destination: layout.image.base,
            slot_workspace: layout.workspace().size,
            apob_destination: self.apob_destination,
            shared_memory: None,
            psp: PspOptions {
                compress_reset: false,
            },
        };
        assembly.validate()?;
        steps.push(ImageStep::new(
            "flash",
            ImageOperation::AmdEfs(vec![assembly]),
        ));
        Ok(steps)
    }

    fn resolve(&self, host: &Host, selection: &BuildSelection) -> Result<blobs::Resolved, String> {
        let tables = &selection.manifests;
        let inventory = blobs::tables(&tables.board, &tables.platform)?;
        let [(soc, board)] = inventory.as_slice() else {
            return Err("a vendor AMD image needs exactly one firmware inventory".into());
        };
        if board.soc != self.soc {
            return Err(format!(
                "the board's AMD firmware is for {}, not {}",
                board.soc, self.soc
            ));
        }
        if soc.bios_directory != self.bios_directory {
            return Err(format!(
                "the {} blob table's bios-directory is {:?}, the SoC's {:?}",
                board.soc, soc.bios_directory, self.bios_directory
            ));
        }
        let name = tables.board["board"]
            .as_str()
            .ok_or("the board table has no board name")?;
        blobs::resolve(
            soc,
            board,
            name,
            Path::new(BLOBS_DIR),
            self.flash.size as u32,
        )
        .map_err(|e| format!("{}: {e}", host.name))
    }
}
