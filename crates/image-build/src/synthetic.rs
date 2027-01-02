// SPDX-License-Identifier: MIT OR Apache-2.0
//! Plan-driven synthetic donor and flash fixtures for CI and emulation tests.
//! Dispatched purely on [`ImageOperation`] / [`fstart_core::FlashLayout`] rather
//! than board names. Never flash an image built from these inert fixtures.

use crate::{
    amd::{
        apcb::is_apcb,
        assembly::{AmdAssembly, Firmware, PspFiles},
        blobs::{BoardBlobs, SocBlobs},
    },
    build_plan::ImageOperation,
    bundle::{Bundle, OUTPUT, WORKSPACE},
    files::{Files, MemoryFiles},
    image_steps::{ImageContext, execute},
    intel_flash,
};
use fstart_amdfw_format::{
    Soc,
    apcb::build::{self, V3Layout},
    directory::bios,
    microcode,
};
use fstart_core::{IntelIfdFlashLayout, IntelIfdRegion as Kind, memory::IfdVersion};
use std::{
    io::{Cursor, Write},
    path::Path,
};

/// Result of synthesizing a test fixture for a bundle.
pub enum SyntheticFixture {
    /// An inert donor or Intel flash ROM to pass to `compose-bundle`.
    Donor(Vec<u8>),
    /// A directly assembled emulation image for bundles whose donor tables pin
    /// a vendor half SHA-256 and therefore reject any synthetic donor.
    Assembled(Vec<u8>),
}

fn empty_apcb(layout: V3Layout) -> Result<Vec<u8>, String> {
    let mut bytes = vec![0xff; 4096];
    build::write_override_apcb(&mut bytes, layout, 1, None, &[])
        .map_err(|e| format!("fixture APCB: {e:?}"))?;
    Ok(bytes)
}

fn inert_patch(equivalence_id: u16) -> Result<Vec<u8>, String> {
    let size = microcode::patch_size(equivalence_id)
        .ok_or_else(|| format!("unknown test patch size for {equivalence_id:#06x}"))?;
    let mut dummy = vec![0; size];
    dummy[4] = 1; // Nonzero patch ID; the payload is intentionally all zero.
    dummy[0x18..0x1a].copy_from_slice(&equivalence_id.to_le_bytes());
    Ok(dummy)
}

/// Family-appropriate synthetic equivalence ID for BIOS directory `0x66`
/// microcode entries, which carry no equivalence ID in board tables.
fn synthetic_microcode_id(soc: Soc, instance: u8) -> u16 {
    match (soc, instance) {
        (Soc::Genoa, 0) => 0xa111,
        (Soc::Genoa, 1) => 0xa112,
        (Soc::Genoa, _) => 0xaa02,
        (Soc::Turin, 0) => 0xb020,
        (Soc::Turin, 1) => 0xb021,
        (Soc::Turin, _) => 0xb110,
        (Soc::Siena, _) => 0xaa02,
        (Soc::Milan, _) => 0xa011,
        (Soc::Rome | Soc::Matisse | Soc::Vermeer, _) => 0x8310,
        (Soc::Naples | Soc::Zeppelin | Soc::Picasso, _) => 0x8012,
        (Soc::Phoenix, _) => 0xa741,
    }
}

fn find_table<'a>(
    tables: &'a [(SocBlobs, BoardBlobs)],
    half: &AmdAssembly,
    files: &PspFiles,
) -> Result<&'a (SocBlobs, BoardBlobs), String> {
    let mut matches = tables.iter().filter(|(soc, _)| {
        soc.bios_directory == half.bios_directory
            && soc.generation_word == files.generation_word
            && soc.efs_offset == files.efs_offset
    });
    let table = matches
        .next()
        .ok_or("missing matching SoC blob table for flash half")?;
    if matches.next().is_some() {
        return Err("ambiguous SoC blob table for flash half".into());
    }
    Ok(table)
}

fn synthetic_bios_blob(
    files: &PspFiles,
    board: &BoardBlobs,
    key: crate::amd::Key,
    path: &str,
) -> Result<Vec<u8>, String> {
    if is_apcb(key) {
        if let Some(layout) = files.apcb_overlay.synthesize_v3 {
            return empty_apcb(layout);
        }
        if !files.apcb_overlay.tokens.is_empty() || !files.apcb_overlay.cxl_regions.is_empty() {
            let soc = Soc::from_name(&board.soc)
                .ok_or_else(|| format!("unknown SoC {:?} for synthetic APCB", board.soc))?;
            // Turin shares Genoa's v3 token container format for inert emulation
            // images (no PSP consumes its DRAM settings).
            let layout = soc
                .apcb_v3_layout()
                .or_else(|| (soc == Soc::Turin).then_some(V3Layout::GENOA))
                .ok_or_else(|| format!("no synthetic APCB v3 layout for {}", soc.name()))?;
            return empty_apcb(layout);
        }
    } else if key.kind == bios::MICROCODE {
        let soc = Soc::from_name(&board.soc)
            .ok_or_else(|| format!("unknown SoC {:?} for synthetic microcode", board.soc))?;
        return inert_patch(synthetic_microcode_id(soc, key.instance));
    }
    Ok(path.as_bytes().to_vec())
}

/// Synthesize a minimal valid Intel descriptor-mode SPI ROM matching `layout`.
/// Non-descriptor regions are filled with non-erased, non-zero bytes so
/// [`crate::intel_flash::validate`] accepts ME and GbE regions.
pub fn synthesize_ifd_rom(layout: &IntelIfdFlashLayout) -> Result<Vec<u8>, String> {
    layout.check()?;
    if layout
        .regions
        .as_slice()
        .iter()
        .any(|r| r.kind.flreg_index().is_none())
    {
        return Err("cannot synthesize an unnumbered Intel flash region".into());
    }
    let size = layout.size() as usize;
    let (nc, d0, d1) = encode_ifd_components(size)?;
    let (density_bits, page_mask) = intel_flash::version_params(layout.version);
    let max_idx = layout
        .regions
        .as_slice()
        .iter()
        .filter_map(|r| r.kind.flreg_index())
        .max()
        .unwrap_or(0);
    let (nr_field, count) = match layout.version {
        IfdVersion::V1 => {
            if max_idx > 4 {
                return Err("legacy V1 IFD supports at most 5 regions".into());
            }
            let nr = max_idx.max(1);
            ((nr as u32) << 24, nr + 1)
        }
        IfdVersion::V1_5 | IfdVersion::V2 => (0, Kind::REGISTERS.len()),
    };

    // Fill with a non-zero, non-0xff pattern so ME/GbE regions pass validation.
    let mut rom = vec![0x6b; size];
    let write_u32 = |buf: &mut [u8], offset: usize, value: u32| {
        buf[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    };
    // Section layout: FCBA=0x30 (3), FRBA=0x40 (4), FMBA=0x80 (8), no straps.
    let fcba = 0x30usize;
    let frba = 0x40usize;
    let flmap0 = 3u32 | (nc << 8) | (4 << 16) | nr_field;
    let flmap1 = 8u32;
    let flcomp = d0 | (d1 << density_bits);
    write_u32(&mut rom, 0x10, intel_flash::SIGNATURE);
    write_u32(&mut rom, 0x14, flmap0);
    write_u32(&mut rom, 0x18, flmap1);
    write_u32(&mut rom, fcba, flcomp);

    for (index, kind) in Kind::REGISTERS.into_iter().take(count).enumerate() {
        let word = match layout.regions.as_slice().iter().find(|r| r.kind == kind) {
            Some(region) => {
                let first = region.offset >> 12;
                let last = ((region.offset + region.size) >> 12) - 1;
                if first > page_mask || last > page_mask {
                    return Err(format!(
                        "IFD {} region exceeds address width",
                        kind.as_str()
                    ));
                }
                first | (last << 16)
            }
            None => page_mask,
        };
        write_u32(&mut rom, frba + index * 4, word);
    }
    Ok(rom)
}

fn encode_ifd_components(size: usize) -> Result<(u32, u32, u32), String> {
    const MIN_CHIP: usize = 512 << 10;
    const MAX_CHIP: usize = 64 << 20;
    let density = |chip: usize| -> Option<u32> {
        (chip.is_power_of_two() && (MIN_CHIP..=MAX_CHIP).contains(&chip))
            .then(|| (chip / MIN_CHIP).trailing_zeros())
    };
    if let Some(d0) = density(size) {
        return Ok((0, d0, 0));
    }
    for d0 in 0..=7u32 {
        let c0 = MIN_CHIP << d0;
        if let Some(c1) = size.checked_sub(c0)
            && let Some(d1) = density(c1)
        {
            return Ok((1, d0, d1));
        }
    }
    Err(format!(
        "IFD capacity {size:#x} cannot be encoded as 1 or 2 SPI chips"
    ))
}

/// Wrap a synthetic donor ROM in a vendor-style update ZIP alongside
/// non-matching members so assemblers exercise ZIP extraction.
pub fn wrap_update_zip(donor: &[u8]) -> Result<Vec<u8>, String> {
    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in [
        ("flash.nsh", &b"echo synthetic update\n"[..]),
        ("other.rom", &vec![0xff; 1 << 20][..]),
        ("SYNTHETIC.ROM", donor),
    ] {
        archive
            .start_file(name, options)
            .map_err(|e| e.to_string())?;
        archive.write_all(bytes).map_err(|e| e.to_string())?;
    }
    archive
        .finish()
        .map(|cursor| cursor.into_inner())
        .map_err(|e| e.to_string())
}

impl Bundle {
    fn has_pinned_donor(&self) -> bool {
        self.manifest
            .packed_donor
            .as_ref()
            .is_some_and(|d| d.tables.iter().any(|(_, b)| b.donor_sha256.is_some()))
    }

    /// Synthesize an inert donor or Intel flash image for this bundle,
    /// dispatched purely on the plan's [`ImageOperation`] / `FlashLayout`.
    /// Fails for bundles whose donor tables pin a vendor half SHA-256.
    pub fn synthesize_donor(&self) -> Result<Vec<u8>, String> {
        if self.has_pinned_donor() {
            return Err(
                "bundle pins a vendor donor SHA-256; use synthesize_fixture() instead".into(),
            );
        }
        match self.manifest.plan.images.last().map(|s| &s.operation) {
            Some(ImageOperation::AmdEfs(halves)) => self.synthesize_amd_donor(halves),
            Some(ImageOperation::X86Flash(_) | ImageOperation::Ffs(_)) => {
                let layout = self.intel_layout()?;
                synthesize_ifd_rom(&layout)
            }
            _ => Err("plan does not accept a donor or Intel flash image".into()),
        }
    }

    /// Synthesize an emulation fixture for this bundle: an inert donor ROM for
    /// unpinned bundles, or a directly assembled image for hash-pinned bundles.
    pub fn synthesize_fixture(&self) -> Result<SyntheticFixture, String> {
        if self.has_pinned_donor() {
            return self.assemble_synthetic().map(SyntheticFixture::Assembled);
        }
        self.synthesize_donor().map(SyntheticFixture::Donor)
    }

    fn synthesize_amd_donor(&self, halves: &[AmdAssembly]) -> Result<Vec<u8>, String> {
        let tables = &self
            .manifest
            .packed_donor
            .as_ref()
            .ok_or("missing AMD blob tables")?
            .tables;
        let mut donor = Vec::new();
        for half in halves {
            let mut half = half.clone();
            let Firmware::Packed { files, .. } = &half.firmware else {
                return Err("expected packed PSP firmware".into());
            };
            let (soc, board) = find_table(tables, &half, files)?;
            let window = half.ffs.take().ok_or("missing FFS window")?;
            let blobs = half
                .bindings()?
                .iter()
                .map(|binding| {
                    if binding.environment.starts_with("BIOS_")
                        && let Some(bios_file) = files.bios.iter().find(|f| f.path == binding.path)
                    {
                        synthetic_bios_blob(files, board, bios_file.key, &binding.path)
                    } else {
                        Ok(binding.path.as_bytes().to_vec())
                    }
                })
                .collect::<Result<Vec<_>, _>>()?;
            let refs: Vec<_> = blobs.iter().map(Vec::as_slice).collect();
            let mut image = half.assemble(&refs, &vec![0x55; half.reset_size as usize], None)?;
            if !image.is_whole_flash(half.flash_size) {
                return Err("synthesized AMD donor half is not a whole flash".into());
            }
            if !soc.vbios.is_empty() {
                return Err("synthetic AMD donor does not support VBIOS blobs".into());
            }
            let mut free = &mut image.bytes[window.offset as usize..][..window.size as usize];
            for entry in &soc.microcode {
                free.write_all(&inert_patch(entry.equivalence_id)?)
                    .map_err(|_| "test patches exceed FFS window")?;
            }
            donor.extend(image.bytes);
        }
        Ok(donor)
    }

    fn assemble_synthetic(&self) -> Result<Vec<u8>, String> {
        let Some(ImageOperation::AmdEfs(halves)) =
            self.manifest.plan.images.last().map(|s| &s.operation)
        else {
            return Err("assemble_synthetic requires an AMD EFS plan".into());
        };
        let tables = &self
            .manifest
            .packed_donor
            .as_ref()
            .ok_or("missing AMD blob tables")?
            .tables;
        let files = MemoryFiles(self.files.0.clone());
        for half in halves {
            let Firmware::Packed { files: psp, .. } = &half.firmware else {
                return Err("expected packed PSP firmware".into());
            };
            let (_, board) = find_table(tables, half, psp)?;
            for file in &psp.psp {
                files.write(Path::new(&file.path), file.path.as_bytes())?;
            }
            for file in &psp.bios {
                let data = synthetic_bios_blob(psp, board, file.key, &file.path)?;
                files.write(Path::new(&file.path), &data)?;
            }
        }
        let m = &self.manifest;
        let images = execute(
            &m.plan,
            &ImageContext {
                files: &files,
                workspace_root: Path::new(WORKSPACE),
                board_dir: &m.board_dir,
                board_name: &m.board,
                stages: &m.stages,
                smm_images: &m.smm_images,
                output_dir: Path::new(OUTPUT),
                inputs: &Default::default(),
                payload_files: &[],
                signing_key: None,
                mode: Default::default(),
                settings: &Default::default(),
            },
        )?;
        files.read(&images.image)
    }
}
