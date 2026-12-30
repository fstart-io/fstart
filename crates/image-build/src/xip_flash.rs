//! Non-x86 XIP flash image composition (ASPEED BMC and QEMU banked/pflash
//! images).
use crate::build_plan::BuildPlan;
use crate::plan::Span;
use crate::summary::{FlashArea, Placement};
use fstart_core::ffs::trust::TRUST_SIZE;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// A non-x86 XIP flash image: either single-bank (FFS starting at offset 0 of
/// the flash, with the initial stage already finalized inside it) or two-bank
/// (an uncompressed initial stage in `[0..ffs_start)` and the FFS starting at
/// `ffs_start`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XipFlashAssembly {
    /// The FFS image step whose artefact the flash carries.
    pub ffs: String,
    /// The initial stage unit placed in the stage bank when
    /// `firmware.base != flash.base`.
    pub stage_unit: String,
    /// Whole composite flash window (`cpu_base..cpu_base + size`).
    pub flash: Span,
    /// Where the FFS sits inside `flash` (`cpu_base..cpu_base + size`).
    pub firmware: Span,
}

impl XipFlashAssembly {
    pub fn validate(&self, plan: &BuildPlan) -> Result<(), String> {
        if !plan.stages.contains(&self.stage_unit) {
            return Err(format!(
                "XIP flash stage unit {} is no image stage",
                self.stage_unit
            ));
        }
        self.flash.end()?;
        self.firmware.end()?;
        if !self.flash.contains(self.firmware.base, self.firmware.size) {
            return Err("FFS window lies outside the composite flash image".into());
        }
        if let Ok(ffs) = plan.ffs_assembly() {
            match ffs.build.firmware_image {
                fstart_core::FirmwareImagePolicy::MemoryMapped { cpu_base, size }
                    if cpu_base == self.firmware.base && size == self.firmware.size => {}
                _ => {
                    return Err(
                        "XIP flash firmware window disagrees with FFS firmware_image policy".into(),
                    );
                }
            }
        }
        usize::try_from(self.flash.size)
            .map_err(|_| "XIP flash image size exceeds host memory".to_string())?;
        Ok(())
    }

    /// Compose the flash image from the consumed FFS bytes and (when
    /// two-bank) the linked stage ELF or flat binary.
    pub(crate) fn compose(
        &self,
        ffs: &[u8],
        trust_bytes: &[u8; TRUST_SIZE],
        ffs_anchor_offset: usize,
        stage_elf: impl FnOnce() -> Result<Vec<u8>, String>,
        stage_elf_path: &Path,
        stage_bin: impl FnOnce() -> Result<Vec<u8>, String>,
    ) -> Result<(Vec<u8>, Placement), String> {
        let flash_end = self.flash.end()?;
        let _ = self.firmware.end()?;
        if !self.flash.contains(self.firmware.base, self.firmware.size) {
            return Err("FFS window lies outside the composite flash image".into());
        }
        let firmware_size = usize::try_from(self.firmware.size)
            .map_err(|_| "FFS window size exceeds host memory".to_string())?;
        if ffs.len() > firmware_size {
            return Err(format!(
                "FFS image ({} bytes) exceeds its firmware window ({firmware_size} bytes)",
                ffs.len(),
            ));
        }
        let flash_size = usize::try_from(self.flash.size)
            .map_err(|_| "XIP flash image size exceeds host memory".to_string())?;
        let ffs_start = usize::try_from(self.firmware.base - self.flash.base)
            .map_err(|_| "FFS offset is too large".to_string())?;
        let ffs_end = ffs_start
            .checked_add(ffs.len())
            .filter(|&end| end <= flash_size)
            .ok_or_else(|| "FFS range overflows composite flash image".to_string())?;

        let mut image = vec![0xffu8; flash_size];

        if ffs_start != 0 {
            let elf_data = stage_elf()?;
            let segments = crate::elf::load_segments(&elf_data, stage_elf_path)?;
            let mut stage_segment_count = 0u32;
            for segment in segments.into_iter().filter(|segment| segment.filesz != 0) {
                let segment_end = segment
                    .paddr
                    .checked_add(segment.filesz)
                    .ok_or_else(|| "stage ELF segment address overflows".to_string())?;
                if segment_end <= self.flash.base || segment.paddr >= flash_end {
                    continue;
                }
                if segment.paddr < self.flash.base || segment_end > self.firmware.base {
                    return Err(format!(
                        "stage ELF segment [{:#x}..{segment_end:#x}) straddles the stage bank [{:#x}..{:#x})",
                        segment.paddr, self.flash.base, self.firmware.base
                    ));
                }
                let dst_start = usize::try_from(segment.paddr - self.flash.base)
                    .map_err(|_| "stage ELF segment offset is too large".to_string())?;
                let size = usize::try_from(segment.filesz)
                    .map_err(|_| "stage ELF segment size is too large".to_string())?;
                let src_start = usize::try_from(segment.offset)
                    .map_err(|_| "stage ELF segment file offset is too large".to_string())?;
                let src = elf_data
                    .get(src_start..src_start.checked_add(size).ok_or("segment overflow")?)
                    .ok_or_else(|| "stage ELF segment extends past end of file".to_string())?;
                image[dst_start..dst_start + size].copy_from_slice(src);
                stage_segment_count += 1;
            }
            if stage_segment_count == 0 {
                // A RAM-linked stage is still flashed at offset zero for its
                // reset stub to relocate. Its flat binary is already contiguous
                // by PT_LOAD address, unlike an ELF whose addresses lie in RAM.
                let stage = stage_bin()?;
                if stage.len() > ffs_start {
                    return Err(format!(
                        "RAM-linked stage ({} bytes) overlaps the FFS window at {ffs_start:#x}",
                        stage.len()
                    ));
                }
                image[..stage.len()].copy_from_slice(&stage);
            }
            // Two-bank placement has a separate uncompressed reset copy. In the
            // single-bank packed case the builder already finalized the initial
            // stage at offset zero, including its locator and constant policy.
            crate::patch::patch_trust(&mut image[..ffs_start], trust_bytes)?;
            crate::patch::patch_locator(&mut image[..ffs_start], ffs, ffs_anchor_offset)?;
        }

        image[ffs_start..ffs_end].copy_from_slice(ffs);

        Ok((
            image,
            Placement {
                areas: vec![
                    FlashArea::new("stage", 0u64, ffs_start as u64),
                    FlashArea::new("ffs", ffs_start as u64, self.firmware.size),
                ],
                ffs_offset: ffs_start as u64,
            },
        ))
    }
}
