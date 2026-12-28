// SPDX-License-Identifier: MIT OR Apache-2.0
//! A flash of 16 MiB halves, one per SoC: each is an image of its own
//! ([`AmdAssembly`]), and a SoC's boot ROM takes the first whose EFS
//! generation word it accepts, lower half first (AMD #55758 §4.1.7).
use super::assembly::{AmdAssembly, Firmware};
use fstart_amdfw_format::HALF_SIZE;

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
