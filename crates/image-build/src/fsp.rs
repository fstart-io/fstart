// SPDX-License-Identifier: MIT OR Apache-2.0
//! Intel FSP components in the flash image.
//!
//! On split Intel images, `FSP-T` (when present) stays at its fixed reset/CAR
//! address in immutable RO, while `FSP-M` and `FSP-S` are placed inside each
//! slot's FFS as uncompressed 4 KiB-aligned files and rebased in place to each
//! destination's physical flash address.

use crate::build_plan::FspImage;
use fstart_core::ffs::{Compression, FileType, SegmentFlags, SegmentKind};
use fstart_ffs::builder::{
    FileAlignment, FileLayout, FilePatch, FinalizedExternalFile, InputFile, InputRegion,
    InputSegment,
};
use fstart_fsp::{Identity, Kind, components, rebase_in_place};

/// Place `FSP-T` (when used) as a fixed external RO file and add `FSP-M` and
/// `FSP-S` as uncompressed, 4 KiB-aligned slot-local FFS files ready to be
/// rebased for each destination (`RO`, `Slot A`, `Slot B`).
pub(crate) fn stage_split(
    regions: &mut [InputRegion],
    alignments: &mut Vec<FileAlignment>,
    plan: &FspImage,
    fd: &[u8],
    ro_size: u32,
) -> Result<Vec<FinalizedExternalFile>, String> {
    let [InputRegion::Container { files, .. }] = regions else {
        return Err("a split Intel image needs one RO container".into());
    };
    let ro_base = (1u64 << 32) - u64::from(ro_size);
    let mut fixed = Vec::new();
    for component in checked_components(plan, fd)? {
        let kind = component.kind();
        let name = kind.file_name();
        match kind {
            Kind::TempRam => {
                fixed.push(FinalizedExternalFile {
                    file: name.into(),
                    offset: u64::from(component.base())
                        .checked_sub(ro_base)
                        .and_then(|offset| u32::try_from(offset).ok())
                        .ok_or_else(|| format!("{name} lies below RO"))?,
                    data: component.bytes().to_vec(),
                });
            }
            Kind::Memory | Kind::Silicon => {
                if files.iter().any(|f| f.name == name) {
                    return Err(format!("duplicate FFS file '{name}'"));
                }
                files.push(InputFile {
                    name: name.into(),
                    file_type: FileType::Data,
                    segments: vec![InputSegment {
                        name: ".fsp".into(),
                        kind: SegmentKind::Code,
                        data: component.bytes().to_vec(),
                        mem_size: None,
                        load_addr: 0,
                        compression: Compression::None,
                        flags: SegmentFlags::CODE,
                    }],
                });
                alignments.push(FileAlignment {
                    file: name.into(),
                    alignment: 4096,
                });
            }
        }
    }
    Ok(fixed)
}

/// Rebase slot-local `fsp-m` and `fsp-s` files inside an FFS layout to the
/// exact physical CPU addresses they will occupy when placed at
/// `destination_base`.
pub(crate) fn rebase_in_ffs(
    files: &[FileLayout],
    destination_base: u64,
) -> Result<Vec<FilePatch>, String> {
    let mut patches = Vec::new();
    for kind in [Kind::Memory, Kind::Silicon] {
        let name = kind.file_name();
        let file = files
            .iter()
            .find(|f| f.file == name)
            .ok_or_else(|| format!("missing slot-local FSP file '{name}' in FFS layout"))?;
        let target = destination_base
            .checked_add(u64::from(file.offset))
            .and_then(|addr| u32::try_from(addr).ok())
            .ok_or_else(|| format!("{name} physical address exceeds 32-bit FSP range"))?;
        if target & 0xfff != 0 {
            return Err(format!(
                "{name} at {target:#x} is not 4 KiB-aligned in destination {destination_base:#x}"
            ));
        }
        let mut rebased = file.data.clone();
        rebase_in_place(&mut rebased, target)
            .map_err(|e| format!("failed to rebase {name} to {target:#x}: {e:?}"))?;
        patches.push(FilePatch {
            file: name.into(),
            offset: 0,
            expected: file.data.clone(),
            bytes: rebased,
        });
    }
    Ok(patches)
}

fn checked_components<'a>(
    plan: &FspImage,
    fd: &'a [u8],
) -> Result<Vec<fstart_fsp::Component<'a>>, String> {
    let find = |kind| {
        let mut matching = (components(fd).map(|(_, component)| component))
            .filter(|component| component.kind() == kind);
        match (matching.next(), matching.next()) {
            (Some(component), None) => Ok(component),
            _ => Err(format!(
                "{}: needs exactly one {kind:?} component",
                plan.path
            )),
        }
    };
    let identity = |component: &crate::build_plan::FspComponent| Identity {
        image_id: component.image_id,
        image_revision: component.image_revision,
        extended_image_revision: component.extended_image_revision,
    };
    // Only FSP-T has a fixed address linked into the reset prolog. Client
    // FSPs can ship FSP-M and FSP-S at different revisions, so verify each
    // component against its own expected build.
    let wanted = (plan
        .temp_ram
        .as_ref()
        .map(|component| {
            (
                Kind::TempRam,
                identity(&component.build),
                Some(component.base),
            )
        })
        .into_iter())
    .chain([
        (Kind::Memory, identity(&plan.memory), None),
        (Kind::Silicon, identity(&plan.silicon), None),
    ]);
    let mut checked = Vec::new();
    for (kind, build, linked) in wanted {
        let component = find(kind)?;
        // FSP-T takes its configuration before any code could check this.
        let found = component.identity();
        if found != build {
            return Err(format!(
                "{}: {kind:?} is of build {found:x?}, the firmware is made for {build:x?}",
                plan.path
            ));
        }
        component
            .entry_point()
            .and_then(|_| match kind {
                Kind::Silicon => component.notify_phase().map(drop),
                Kind::TempRam | Kind::Memory => Ok(()),
            })
            .map_err(|error| format!("{}: {kind:?}: {error:?}", plan.path))?;
        let base = u64::from(component.base());
        if let Some(expected) = linked.filter(|expected| *expected != base) {
            return Err(format!(
                "{}: {kind:?} is linked to {base:#x}, the platform expects {expected:#x}",
                plan.path
            ));
        }
        checked.push(component);
    }
    Ok(checked)
}
