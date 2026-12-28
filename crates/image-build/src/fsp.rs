// SPDX-License-Identifier: MIT OR Apache-2.0
//! Intel FSP components in the flash image. They run in place, so each goes
//! to the address its header says it was linked or rebased to.
use crate::build_plan::FspImage;
use fstart_core::ffs::{Compression, FileType, SegmentFlags, SegmentKind};
use fstart_ffs::builder::{ExternalInputFile, InputRegion, InputSegment};
use fstart_fsp::{Identity, Kind, components};

/// Describe the components of the combined image `fd` as external files of
/// the read-only container, which ends at 4 GiB. The FFS builder rejects one
/// that overlaps another file or the FFS itself.
pub(crate) fn place(regions: &mut [InputRegion], plan: &FspImage, fd: &[u8]) -> Result<(), String> {
    let Some((external_files, size)) = regions.iter_mut().find_map(|region| match region {
        InputRegion::Container {
            external_files,
            size: Some(size),
            ..
        } => Some((external_files, u64::from(*size))),
        _ => None,
    }) else {
        return Err("an FSP needs a sized read-only container at the top of 4 GiB".into());
    };
    let start = (1u64 << 32) - size;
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
    // The bootblock has the addresses of FSP-T and FSP-M linked in. Client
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
        (
            Kind::Memory,
            identity(&plan.memory.build),
            Some(plan.memory.base),
        ),
        (Kind::Silicon, identity(&plan.silicon), None),
    ]);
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
        let offset = base
            .checked_sub(start)
            .and_then(|offset| u32::try_from(offset).ok())
            .ok_or_else(|| format!("{}: {kind:?} at {base:#x} lies below the flash", plan.path))?;
        external_files.push(ExternalInputFile {
            name: kind.file_name().into(),
            file_type: FileType::Data,
            offset,
            segments: vec![InputSegment {
                name: ".fsp".into(),
                kind: SegmentKind::Code,
                data: component.bytes().to_vec(),
                mem_size: None,
                load_addr: base,
                compression: Compression::None,
                flags: SegmentFlags::CODE,
            }],
        });
    }
    Ok(())
}
