// SPDX-License-Identifier: MIT OR Apache-2.0
//! Intel FSP components in the flash image. They run in place, so each goes
//! to the address its header says it was linked or rebased to.
use crate::build_plan::FspImage;
use fstart_core::ffs::{Compression, FileType, SegmentFlags, SegmentKind};
use fstart_ffs::builder::{ExternalInputFile, InputRegion, InputSegment};
use fstart_fsp::{Kind, components};

/// The FFS name of a component, by which stages find it.
fn file_name(kind: Kind) -> &'static str {
    match kind {
        Kind::TempRam => "fsp-t",
        Kind::Memory => "fsp-m",
        Kind::Silicon => "fsp-s",
    }
}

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
    for kind in [Kind::TempRam, Kind::Memory, Kind::Silicon] {
        let mut matching = components(fd).filter(|(_, component)| component.kind() == kind);
        let (Some((_, component)), None) = (matching.next(), matching.next()) else {
            return Err(format!(
                "{}: needs exactly one {kind:?} component",
                plan.path
            ));
        };
        component
            .entry_point()
            .map_err(|error| format!("{}: {kind:?}: {error:?}", plan.path))?;
        let base = u64::from(component.base());
        // The bootblock has these addresses linked in.
        let expected = match kind {
            Kind::TempRam => plan.temp_ram_base,
            Kind::Memory => plan.memory_base,
            Kind::Silicon => base,
        };
        if base != expected {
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
            name: file_name(kind).into(),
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

#[cfg(test)]
mod tests {
    use super::*;

    const FLASH: u32 = 16 << 20;
    const TEMP_RAM: u32 = 0xffef_0000;

    /// A page-sized component with the header fields the parser reads.
    fn component(kind: u16, base: u32) -> Vec<u8> {
        const HEADER: usize = 0x94;
        let mut bytes = vec![0xffu8; 0x1000];
        bytes[HEADER..HEADER + 0x48].fill(0);
        let mut put = |at: usize, data: &[u8]| {
            bytes[HEADER + at..HEADER + at + data.len()].copy_from_slice(data);
        };
        put(0, b"FSPH");
        put(4, &0x48u32.to_le_bytes());
        put(10, &[0x20, 3]);
        put(24, &0x1000u32.to_le_bytes());
        put(28, &base.to_le_bytes());
        put(34, &(kind << 12).to_le_bytes());
        // The entry of its kind: FSP-T, FSP-M or FSP-S.
        put([48, 60, 68][usize::from(kind) - 1], &0x200u32.to_le_bytes());
        bytes
    }

    fn regions() -> Vec<InputRegion> {
        vec![InputRegion::Container {
            name: "ro".into(),
            files: vec![],
            external_files: vec![],
            size: Some(FLASH),
        }]
    }

    fn plan() -> FspImage {
        FspImage {
            path: "Server.fd".into(),
            temp_ram_base: TEMP_RAM.into(),
            memory_base: 0xffc0_0000,
        }
    }

    fn external(regions: &[InputRegion]) -> Vec<(&str, u32, u64)> {
        let InputRegion::Container { external_files, .. } = &regions[0] else {
            unreachable!()
        };
        (external_files.iter())
            .map(|f| (f.name.as_str(), f.offset, f.segments[0].load_addr))
            .collect()
    }

    #[test]
    fn components_go_to_their_linked_addresses() {
        let fd = [
            component(1, TEMP_RAM),
            component(2, 0xffc0_0000),
            component(3, 0xff90_0000),
        ]
        .concat();
        let mut regions = regions();
        place(&mut regions, &plan(), &fd).unwrap();
        assert_eq!(
            external(&regions),
            [
                ("fsp-t", 0xef_0000, 0xffef_0000),
                ("fsp-m", 0xc0_0000, 0xffc0_0000),
                ("fsp-s", 0x90_0000, 0xff90_0000),
            ]
        );
    }

    #[test]
    fn unusable_images_are_rejected() {
        let t = component(1, TEMP_RAM);
        let m = component(2, 0xffc0_0000);
        let s = component(3, 0xff90_0000);
        for (fd, reason) in [
            ([&t[..], &m].concat(), "exactly one Silicon"),
            ([&t[..], &m, &m, &s].concat(), "exactly one Memory"),
            (
                [&component(1, 0xffee_0000)[..], &m, &s].concat(),
                "the platform expects",
            ),
            (
                [&t[..], &m, &component(3, 0xfe00_0000)].concat(),
                "below the flash",
            ),
        ] {
            let error = place(&mut regions(), &plan(), &fd).unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
    }
}
