// SPDX-License-Identifier: MIT OR Apache-2.0
//! A flash of 16 MiB halves, one per SoC: each is an image of its own
//! ([`AmdAssembly`]), and a SoC's boot ROM takes the first whose EFS
//! generation word it accepts, lower half first (AMD #55758 §4.1.7).
use super::assembly::{AmdAssembly, Firmware};
use crate::build_plan::{BuildPlan, ImageOperation};
pub use fstart_amdfw_format::HALF_SIZE;
use fstart_amdfw_format::{Profile, ROM2_BASE, booted_half};
use serde::{Deserialize, Serialize};

/// One 16 MiB half of a 32 MiB flash (a 16 MiB flash is its lower half).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FlashHalf {
    Lower,
    Upper,
}

impl FlashHalf {
    pub const fn range(self) -> core::ops::Range<usize> {
        match self {
            Self::Lower => 0..HALF_SIZE,
            Self::Upper => HALF_SIZE..2 * HALF_SIZE,
        }
    }
}

/// One image, or the two 16 MiB halves of a flash: each ends with the reset
/// image its PSP starts, both carry one FFS, and their EFS generation words
/// differ, by which a SoC's boot ROM knows its half.
pub fn validate(halves: &[AmdAssembly]) -> Result<(), String> {
    let [lower, upper] = halves else {
        return match halves {
            [_] => Ok(()),
            _ => Err("an AMD flash has one or two halves".into()),
        };
    };
    let ends_with_reset = |half: &AmdAssembly| {
        let Firmware::Packed { reset_offset, .. } = &half.firmware else {
            return false;
        };
        half.flash_size as usize == HALF_SIZE
            && reset_offset.and_then(|r| r.checked_add(half.reset_size)) == Some(half.flash_size)
    };
    let step = |half: &AmdAssembly| half.ffs.as_ref().map(|window| window.step.clone());
    if !halves.iter().all(ends_with_reset)
        || lower.generation_word()? == upper.generation_word()?
        || step(lower) != step(upper)
    {
        return Err("AMD flash halves need 16 MiB each, distinct EFS words and one FFS".into());
    }
    Ok(())
}

/// Each SoC of `halves` boots its own half of `image`, not an earlier one its
/// boot ROM accepts too.
pub fn check_boot_order(halves: &[AmdAssembly], image: &[u8]) -> Result<(), String> {
    for (half, start) in halves.iter().zip([0, HALF_SIZE]) {
        let Some(word) = half.generation_word()? else {
            continue;
        };
        let profile = Profile {
            generation_mask: !word,
            ..Profile::for_source(half.bios_directory)
        };
        let booted = booted_half(image, ROM2_BASE, profile, &[0, HALF_SIZE]);
        if booted != Some(start) {
            return Err(format!(
                "the SoC of the flash half at {start:#x} would boot {booted:x?}"
            ));
        }
    }
    Ok(())
}

/// `plan` with the halves whose firmware the blobs have (`exists` tells which
/// files do; the PSP directory files are a SoC's own): a donor may carry only
/// some of the board's SoCs. A dropped half's microcode leaves the FFS step
/// the flash consumes too. A half with only some of its files fails when it
/// is packed. Images of one half are unchanged.
pub fn keep_present(
    plan: &mut BuildPlan,
    exists: &dyn Fn(&str) -> Result<bool, String>,
) -> Result<(), String> {
    let Some(halves) = plan
        .images
        .iter_mut()
        .find_map(|step| match &mut step.operation {
            ImageOperation::AmdEfs(halves) if halves.len() > 1 => Some(halves),
            _ => None,
        })
    else {
        return Ok(());
    };
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for half in core::mem::take(halves) {
        let Firmware::Packed { files, .. } = &half.firmware else {
            return Err("an AMD flash half is packed from files".into());
        };
        let present = (files.psp.iter()).try_fold(false, |present, f| {
            Ok::<_, String>(present || exists(&f.path)?)
        })?;
        if present {
            kept.push(half);
        } else {
            dropped.extend(files.cpu_microcode().cloned());
        }
    }
    if kept.is_empty() {
        return Err("the blobs have firmware for none of the board's SoCs".into());
    }
    *halves = kept;
    for step in &mut plan.images {
        if let ImageOperation::Ffs(ffs) = &mut step.operation
            && let Some(fstart_core::board::MicrocodeConfig::Amd(microcode)) = &mut ffs.microcode
        {
            (microcode.files).retain(|file| !dropped.iter().any(|gone| gone == file.as_str()));
        }
    }
    Ok(())
}
