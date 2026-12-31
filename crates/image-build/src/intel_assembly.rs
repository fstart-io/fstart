// SPDX-License-Identifier: MIT OR Apache-2.0
//! Fixed-address Intel files around a split x86 image. The common composer
//! owns the reset prolog, all FFS copies and the slot mappings.

use crate::assemble::FfsOutput;
use crate::summary::{FlashArea, Placement};
use crate::x86_flash::{X86FlashAssembly, X86FlashKind};
use std::path::Path;

pub(crate) fn compose(
    operation: &X86FlashAssembly,
    ffs: &[u8],
    elf: &[u8],
    path: &Path,
    output: &FfsOutput,
    notes: &mut Vec<String>,
) -> Result<(Vec<u8>, Placement), String> {
    let X86FlashKind::PrologBody {
        ffs_offset,
        config,
        intel: Some(transport),
        ..
    } = &operation.kind
    else {
        return Err("expected a split Intel image".into());
    };
    let (chip, bios) = transport.windows()?;
    let (mut image, composed) = operation.compose(ffs, elf, path)?;
    notes.extend(composed);
    let mut areas = Vec::new();
    if let fstart_core::FlashLayout::IntelIfd(ifd) = transport.decode()? {
        areas.extend(
            ifd.regions
                .as_slice()
                .iter()
                .map(|area| FlashArea::new(area.kind.as_str(), area.offset, area.size)),
        );
    }
    let first = config.slot_layout.map_or(*ffs_offset, |layout| {
        u64::from(layout.to_slot_layout().start())
    });
    if first < bios.base - chip.base {
        return Err("Intel slot overlaps a non-BIOS flash region".into());
    }
    if let Some(layout) = config.slot_layout {
        use fstart_ffs::slot_state::Slot;
        let layout = layout.to_slot_layout();
        for slot in [Slot::A, Slot::B] {
            if let Some(extent) = layout.extent(slot) {
                areas.push(FlashArea::new(slot.name(), extent.offset, extent.size));
            }
        }
    }
    areas.push(FlashArea::new("RO", *ffs_offset, config.region_size));
    let fixed = chip.base + *ffs_offset + config.region_size;
    let mut cursor = fixed;
    let mut files: Vec<_> = output.external_files.iter().collect();
    files.sort_by_key(|file| file.offset);
    for file in files {
        let offset = *ffs_offset + u64::from(file.offset);
        let base = chip.base + offset;
        let size = file.data.len() as u64;
        if base < cursor
            || base + size > config.prolog.base
            || (file.file == fstart_fsp::Kind::Silicon.file_name() && base != fixed)
        {
            return Err(format!(
                "{} at {base:#x}+{size:#x} conflicts with the fixed RO layout",
                file.file
            ));
        }
        cursor = base + size;
        let target = image
            .get_mut(offset as usize..(offset + size) as usize)
            .ok_or("FSP placement exceeds flash")?;
        target.copy_from_slice(&file.data);
        areas.push(FlashArea::new(&file.file, offset, size));
    }
    areas.push(FlashArea::new(
        "prolog",
        config.prolog.base - chip.base,
        config.prolog.size,
    ));
    if let Some(fit) = &output.fit {
        fit.patch_prolog(&mut image[*ffs_offset as usize..])?;
    }
    Ok((
        image,
        Placement {
            areas,
            ffs_offset: *ffs_offset,
        },
    ))
}
