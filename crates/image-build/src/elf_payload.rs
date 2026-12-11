//! Package a bare ELF payload: its loadable segments flattened into one FFS
//! payload segment, plus a verified asset with the entry point.

use crate::files::Files;
use fstart_core::ffs::{FileType, SegmentFlags, SegmentKind};
use fstart_core::payload_manifest::{ELF_MANIFEST_ASSET, ElfManifest};
use fstart_ffs::builder::{InputFile, InputSegment};
use std::path::Path;

pub(crate) fn add(
    files: &dyn Files,
    compression: fstart_core::ffs::Compression,
    elf_path: &Path,
    ro_files: &mut Vec<InputFile>,
) -> Result<(), String> {
    let data = files
        .read(elf_path)
        .map_err(|e| format!("failed to read ELF payload {}: {e}", elf_path.display()))?;
    let image = crate::elf_flat::flatten(&data)
        .map_err(|e| format!("ELF payload {}: {e}", elf_path.display()))?;
    let manifest = ElfManifest { entry: image.entry };
    ro_files.push(crate::elf_flat::payload_file(image, compression));
    ro_files.push(InputFile {
        name: ELF_MANIFEST_ASSET.into(),
        file_type: FileType::Data,
        segments: vec![InputSegment {
            name: ".data".into(),
            kind: SegmentKind::ReadOnlyData,
            data: manifest.encode().to_vec(),
            mem_size: None,
            load_addr: 0,
            compression: fstart_core::ffs::Compression::None,
            flags: SegmentFlags::RODATA,
        }],
    });
    Ok(())
}
