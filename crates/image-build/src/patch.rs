//! Safe, unique-site binary patching of `TrustBlock`, `LocatorBlock`, and
//! `FlashAnchor` placeholders in stage and flash images.
use fstart_core::ffs::{
    LOCATOR_MAGIC, LOCATOR_SIZE, LocatorBlock,
    trust::{TRUST_SIZE, TrustBlock},
};
use zerocopy::FromBytes;

/// Replace the single `step`-aligned occurrence of `placeholder` in `target`
/// with `replacement`, returning the patched byte offset.
pub(crate) fn patch_unique(
    target: &mut [u8],
    placeholder: &[u8],
    replacement: &[u8],
    step: usize,
    what: &str,
) -> Result<usize, String> {
    if placeholder.len() != replacement.len() {
        return Err(format!("{what} replacement length mismatch"));
    }
    if placeholder.is_empty() || step == 0 || target.len() < placeholder.len() {
        return Err(format!("no unique {what} placeholder found"));
    }
    let mut sites = (0..=target.len() - placeholder.len())
        .step_by(step)
        .filter(|&offset| &target[offset..offset + placeholder.len()] == placeholder);
    let site = sites
        .next()
        .filter(|_| sites.next().is_none())
        .ok_or_else(|| format!("no unique {what} placeholder found"))?;
    target[site..site + replacement.len()].copy_from_slice(replacement);
    Ok(site)
}

/// Canonical wire bytes of an unpatched [`TrustBlock`] placeholder.
#[must_use]
pub(crate) fn trust_placeholder() -> [u8; TRUST_SIZE] {
    let mut placeholder = [0u8; TRUST_SIZE];
    TrustBlock::placeholder().write_to(&mut placeholder);
    placeholder
}

/// Canonical wire bytes of an unpatched [`LocatorBlock`] placeholder.
#[must_use]
pub(crate) fn locator_placeholder() -> [u8; LOCATOR_SIZE] {
    let mut placeholder = [0u8; LOCATOR_SIZE];
    LocatorBlock::placeholder().write_to(&mut placeholder);
    placeholder
}

/// Locate the FFS image's own anchor: the `FSTART01` block whose
/// `total_image_size` and `anchor_offset` describe `ffs` itself.
#[must_use]
pub(crate) fn find_ffs_anchor_offset(ffs: &[u8]) -> Option<usize> {
    ffs.windows(LOCATOR_MAGIC.len())
        .enumerate()
        .find_map(|(offset, window)| {
            if window != LOCATOR_MAGIC {
                return None;
            }
            let (locator, _) = LocatorBlock::read_from_prefix(&ffs[offset..]).ok()?;
            (locator.total_image_size.get() as usize == ffs.len()
                && locator.anchor_offset.get() as usize == offset)
                .then_some(offset)
        })
}

/// Locate the finalized [`TrustBlock`] (with `key_count > 0`) inside `ffs`
/// and return its canonical wire bytes.
pub(crate) fn find_finalized_trust(ffs: &[u8]) -> Result<[u8; TRUST_SIZE], String> {
    if ffs.len() < TRUST_SIZE {
        return Err("no finalized trust block found in the FFS image".into());
    }
    let placeholder = trust_placeholder();
    let trust = (0..=ffs.len() - TRUST_SIZE)
        .step_by(8)
        .filter(|&offset| ffs[offset..offset + TRUST_SIZE] != placeholder)
        .find_map(|offset| {
            TrustBlock::parse(&ffs[offset..offset + TRUST_SIZE]).filter(|block| block.key_count > 0)
        })
        .ok_or("no finalized trust block found in the FFS image")?;
    let mut bytes = [0u8; TRUST_SIZE];
    trust.write_to(&mut bytes);
    Ok(bytes)
}

/// Patch the unique 8-byte-aligned [`TrustBlock`] placeholder in `target` with
/// `trust_bytes`, returning the patched byte offset.
pub(crate) fn patch_trust(
    target: &mut [u8],
    trust_bytes: &[u8; TRUST_SIZE],
) -> Result<usize, String> {
    patch_unique(target, &trust_placeholder(), trust_bytes, 8, "trust")
}

/// Extract the finalized [`TrustBlock`] from `ffs` and patch the unique
/// 8-byte-aligned placeholder in `target`, returning the patched byte offset.
pub(crate) fn patch_trust_from_ffs(target: &mut [u8], ffs: &[u8]) -> Result<usize, String> {
    let trust = find_finalized_trust(ffs)?;
    patch_trust(target, &trust)
}

/// Copy the finalized [`LocatorBlock`] at `ffs_anchor_offset` in `ffs` over the
/// unique placeholder in `target`, returning the patched byte offset.
pub(crate) fn patch_locator(
    target: &mut [u8],
    ffs: &[u8],
    ffs_anchor_offset: usize,
) -> Result<usize, String> {
    let anchor_end = ffs_anchor_offset
        .checked_add(LOCATOR_SIZE)
        .ok_or("FFS anchor range overflows")?;
    let anchor = ffs
        .get(ffs_anchor_offset..anchor_end)
        .ok_or("FFS anchor lies outside the FFS image")?;
    patch_unique(target, &locator_placeholder(), anchor, 1, "locator")
}
