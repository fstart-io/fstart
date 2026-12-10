//! An x86 flash image mapped below 4 GiB, as QEMU's q35 maps its
//! `-bios` image: the FFS at its offset in the flash and the linked
//! stage's file-backed flash segments (bootblock, reset vector) at their
//! load addresses, with the stage's anchor and trust copies patched from
//! the FFS it carries.
use crate::build_plan::BuildPlan;
use crate::plan::Span;
use fstart_core::ffs::trust::{TRUST_SIZE, TrustBlock};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Magic identifying a patched `PrologConfig` block in the reset prolog.
/// Matches `fstart_arch::x86::boot::prolog::PROLOG_CONFIG_MAGIC`.
pub const PROLOG_CONFIG_MAGIC: u64 = 0x4653_5450_524f_4c47;

/// Split prolog+body placement in an x86 flash image: the prolog sits at the
/// top of 4 GiB, the body is the FFS `stage` entry in place (already patched
/// and signed by the FFS builder), and `_fstart_prolog_config` in the prolog
/// records RO's FFS window and the body's offset within it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct X86PrologBodyFlash {
    /// Prolog window at the top of 4 GiB.
    pub prolog: Span,
    /// Reserved RAM/CAR span for the prolog's initial page tables (and later
    /// RO-to-slot handoff data), taken from `X86PrologBody`.
    pub prolog_ram: Span,
    /// Virtual entry address of the body (DRAM address or XIP alias vaddr).
    pub body_entry: u64,
    /// Byte length of RO's FFS window in flash (nonzero, 4 KiB-aligned).
    pub region_size: u64,
}

/// The x86 flash image operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct X86FlashAssembly {
    /// The FFS image step whose artefact the flash carries.
    pub ffs: String,
    /// The stage unit whose linked ELF supplies the flash segments.
    pub stage_unit: String,
    /// Flash size; the flash ends at 4 GiB.
    pub size: u64,
    /// Where the FFS sits in the flash.
    pub ffs_offset: u64,
    /// Optional split prolog+body placement (load-and-jump or XIP-alias).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prolog_body: Option<X86PrologBodyFlash>,
}

impl X86FlashAssembly {
    pub fn validate(&self, plan: &BuildPlan) -> Result<(), String> {
        if !plan.platform.is_x86() {
            return Err("an x86 flash image needs an x86 plan".into());
        }
        if !plan.stages.contains(&self.stage_unit) {
            return Err(format!(
                "x86 flash stage unit {} is no image stage",
                self.stage_unit
            ));
        }
        if self.size == 0 || self.size > 1 << 32 || self.ffs_offset >= self.size {
            return Err("x86 flash size or FFS offset out of range".into());
        }
        if let Some(cfg) = &self.prolog_body {
            let flash_base = (1u64 << 32) - self.size;
            let prolog_end = cfg.prolog.end()?;
            let prolog_ram_end = cfg.prolog_ram.end()?;
            let region_base = flash_base
                .checked_add(self.ffs_offset)
                .ok_or("x86 prolog+body FFS base overflow")?;
            let region_end = region_base
                .checked_add(cfg.region_size)
                .ok_or("x86 prolog+body FFS window overflow")?;
            if prolog_end != 1u64 << 32
                || cfg.prolog.base < flash_base
                || !cfg.prolog.base.is_multiple_of(4096)
                || !self.ffs_offset.is_multiple_of(4096)
                || cfg.region_size == 0
                || !cfg.region_size.is_multiple_of(4096)
                || region_end > cfg.prolog.base
                || !cfg.prolog_ram.base.is_multiple_of(4096)
                || !cfg.prolog_ram.size.is_multiple_of(4096)
                || cfg.prolog_ram.size < crate::linker::X86PrologBody::PROLOG_TABLES_MIN_SIZE
                || prolog_ram_end > 1u64 << 32
                || cfg.prolog_ram.overlaps(cfg.prolog)
            {
                return Err("x86 prolog+body flash parameters out of range".into());
            }
        }
        Ok(())
    }

    /// The flash image of `ffs` and the linked `stage_elf`. Returns the
    /// image and what was patched where.
    pub fn compose(
        &self,
        ffs: &[u8],
        stage_elf: &[u8],
        stage_path: &Path,
    ) -> Result<(Vec<u8>, Vec<String>), String> {
        if let Some(cfg) = &self.prolog_body {
            return self.compose_prolog_body(cfg, ffs, stage_elf, stage_path);
        }
        let size = usize::try_from(self.size).map_err(|_| "x86 flash size exceeds memory")?;
        let flash_base = (1u64 << 32) - self.size;
        let mut flash = vec![0xffu8; size];
        let mut notes = Vec::new();
        overlay_elf_segments(stage_elf, stage_path, &mut flash, flash_base)?;
        notes.push(format!(
            "x86 flash: overlaid flash PT_LOAD segments from {}",
            stage_path.display()
        ));

        let ffs_offset = self.ffs_offset as usize;
        let ffs_end = ffs_offset
            .checked_add(ffs.len())
            .ok_or("FFS range overflows the x86 flash")?;
        let bootblock_start = size.saturating_sub(0x1000); // last 4K
        if ffs_end > bootblock_start {
            return Err(format!(
                "FFS image ({} bytes) at offset {ffs_offset:#x} overlaps boot block at {bootblock_start:#x}",
                ffs.len(),
            ));
        }
        flash[ffs_offset..ffs_end].copy_from_slice(ffs);

        let ffs_anchor = ffs_anchor_offset(ffs)
            .ok_or("failed to locate the patched FSTART anchor in the FFS image")?;
        let stage_anchor =
            elf_symbol_flash_offset(stage_elf, "_fstart_anchor_early", flash_base, self.size)?
                .ok_or_else(|| {
                    format!(
                        "missing _fstart_anchor_early in {} while building the x86 flash",
                        stage_path.display()
                    )
                })?;
        let anchor_size = fstart_core::ffs::LOCATOR_SIZE;
        if ffs_anchor + anchor_size > ffs.len() || stage_anchor + anchor_size > flash.len() {
            return Err(format!(
                "x86 anchor patch out of bounds: FFS offset {ffs_anchor:#x}, flash offset {stage_anchor:#x}"
            ));
        }
        flash[stage_anchor..stage_anchor + anchor_size]
            .copy_from_slice(&ffs[ffs_anchor..ffs_anchor + anchor_size]);
        notes.push(format!(
            "x86 flash: patched anchor at flash offset {stage_anchor:#x} (from FFS offset {ffs_anchor:#x})"
        ));
        // The trust search must see final bytes, and the patched site must
        // not overlap the FFS window it was just copied beside.
        let trust = patch_stage_trust(&mut flash, ffs)?;
        if trust < ffs_end && trust + TRUST_SIZE > ffs_offset {
            return Err(format!(
                "stage trust at flash offset {trust:#x} overlaps the FFS window \
                 [{ffs_offset:#x}..{ffs_end:#x})",
            ));
        }
        notes.push(format!(
            "x86 flash: patched trust at flash offset {trust:#x}"
        ));
        Ok((flash, notes))
    }

    fn compose_prolog_body(
        &self,
        cfg: &X86PrologBodyFlash,
        ffs: &[u8],
        stage_elf: &[u8],
        stage_path: &Path,
    ) -> Result<(Vec<u8>, Vec<String>), String> {
        use fstart_core::ffs::{Compression, EntryContent, FileType};
        use fstart_ffs::FfsReader;

        let size = usize::try_from(self.size).map_err(|_| "x86 flash size exceeds memory")?;
        let flash_base = (1u64 << 32) - self.size;
        let prolog_end = cfg.prolog.end()?;
        let mut flash = vec![0xffu8; size];
        let mut notes = Vec::new();

        let prolog_off = cfg
            .prolog
            .base
            .checked_sub(flash_base)
            .ok_or("x86 prolog lies below the flash")? as usize;

        // 1. Overlay only the identity-mapped prolog PT_LOAD segments at top of 4 GiB.
        overlay_elf_segments_range(
            stage_elf,
            stage_path,
            &mut flash,
            flash_base,
            cfg.prolog.base,
            prolog_end,
        )?;
        notes.push(format!(
            "x86 prolog+body flash: overlaid prolog PT_LOAD segments from {}",
            stage_path.display()
        ));

        // 2. Check flash layout non-overlap and place the signed FFS image.
        let region_base = flash_base
            .checked_add(self.ffs_offset)
            .ok_or("FFS region base overflow")?;
        let region_end = region_base
            .checked_add(cfg.region_size)
            .ok_or("FFS region end overflow")?;
        if region_end > cfg.prolog.base {
            return Err(format!(
                "x86 prolog+body RO region [{region_base:#x}..{region_end:#x}) overlaps prolog at {:#x}",
                cfg.prolog.base
            ));
        }
        if ffs.len() as u64 > cfg.region_size {
            return Err(format!(
                "FFS image ({:#x} bytes) exceeds RO region size ({:#x} bytes)",
                ffs.len(),
                cfg.region_size
            ));
        }
        let ffs_offset = self.ffs_offset as usize;
        let ffs_end = ffs_offset
            .checked_add(ffs.len())
            .ok_or("FFS range overflows the x86 flash")?;
        if ffs_end > prolog_off {
            return Err(format!(
                "x86 prolog+body flash regions overlap (ffs=[{ffs_offset:#x}..{ffs_end:#x}), prolog={prolog_off:#x})"
            ));
        }
        flash[ffs_offset..ffs_end].copy_from_slice(ffs);

        // 3. Locate and verify the body inside the FFS `stage` entry.
        let reader = FfsReader::new(ffs);
        let ffs_anchor = ffs_anchor_offset(ffs)
            .ok_or("failed to locate the patched FSTART anchor in the FFS image")?;
        let anchor = reader
            .read_anchor(ffs_anchor)
            .map_err(|e| format!("failed to read FFS anchor: {e:?}"))?;
        let manifest = reader
            .read_manifest(&anchor)
            .map_err(|e| format!("failed to verify FFS manifest: {e:?}"))?;
        let ro = FfsReader::find_region(&manifest, "ro")
            .map_err(|e| format!("FFS missing 'ro' region: {e:?}"))?;
        let entry = FfsReader::find_entry(ro, &self.stage_unit)
            .map_err(|e| format!("FFS 'ro' region missing '{}' entry: {e:?}", self.stage_unit))?;
        let EntryContent::File {
            file_type: FileType::StageCode,
            segments,
            ..
        } = &entry.content
        else {
            return Err(format!("FFS entry '{}' is not StageCode", self.stage_unit));
        };
        let [seg] = segments.as_slice() else {
            return Err(format!(
                "FFS stage '{}' must be a single flat segment",
                self.stage_unit
            ));
        };
        if seg.compression != Compression::None || seg.stored_size == 0 {
            return Err(format!(
                "FFS stage '{}' must be non-empty and uncompressed",
                self.stage_unit
            ));
        }
        reader
            .verify_entry_digests(entry, ro)
            .map_err(|e| format!("FFS stage '{}' digest mismatch: {e:?}", self.stage_unit))?;

        let entry_ffs_off = u64::from(ro.offset)
            .checked_add(u64::from(entry.offset))
            .and_then(|off| off.checked_add(u64::from(seg.offset)))
            .ok_or("FFS stage offset overflow")?;
        let body_len = u64::from(seg.stored_size);
        if !entry_ffs_off.is_multiple_of(4096) {
            return Err(format!(
                "FFS stage '{}' region offset {entry_ffs_off:#x} is not 4 KiB-aligned",
                self.stage_unit
            ));
        }
        if entry_ffs_off
            .checked_add(body_len)
            .is_none_or(|end| end > cfg.region_size)
        {
            return Err(format!(
                "FFS stage '{}' exceeds RO region size {:#x}",
                self.stage_unit, cfg.region_size
            ));
        }
        let body_flash_off = self
            .ffs_offset
            .checked_add(entry_ffs_off)
            .ok_or("body flash offset overflow")?;
        let body_phys = region_base
            .checked_add(entry_ffs_off)
            .ok_or("body physical address overflow")?;
        if !body_phys.is_multiple_of(4096) {
            return Err(format!(
                "FFS stage '{}' flash address {body_phys:#x} is not 4 KiB-aligned",
                self.stage_unit
            ));
        }
        // The prolog builds its tables inside `prolog_ram` after copying a
        // load-and-jump body: they must not land on it.
        if cfg.body_entry < (1u64 << 32)
            && cfg.prolog_ram.overlaps(Span {
                base: cfg.body_entry,
                size: body_len,
            })
        {
            return Err(format!(
                "prolog RAM at {:#x}+{:#x} overlaps the body at {:#x}+{:#x}",
                cfg.prolog_ram.base, cfg.prolog_ram.size, cfg.body_entry, body_len
            ));
        }
        const XIP_ALIAS_WINDOW_MAX: u64 = 2 * 1024 * 1024;
        if cfg.body_entry >= (1u64 << 32) && body_len > XIP_ALIAS_WINDOW_MAX {
            return Err(format!(
                "XIP-aliased body ({body_len:#x} bytes) exceeds 2 MiB alias window"
            ));
        }

        // Verify the FFS builder patched the body's anchor and trust block in place.
        let body_anchor =
            elf_symbol_flash_offset(stage_elf, "_fstart_body_anchor", cfg.body_entry, body_len)?
                .ok_or("missing _fstart_body_anchor in split body")?;
        let expected_ffs_anchor = usize::try_from(entry_ffs_off)
            .ok()
            .and_then(|off| off.checked_add(body_anchor))
            .ok_or("body anchor offset overflow")?;
        if ffs_anchor != expected_ffs_anchor {
            return Err(format!(
                "FFS anchor at {ffs_anchor:#x} does not match stage '{}' _fstart_body_anchor at {expected_ffs_anchor:#x}",
                self.stage_unit,
            ));
        }
        let mut trust_placeholder = [0u8; TRUST_SIZE];
        TrustBlock::placeholder().write_to(&mut trust_placeholder);
        let stage_bytes = reader.read_segment_data(seg, ro, entry).map_err(|e| {
            format!(
                "failed to read FFS stage '{}' bytes: {e:?}",
                self.stage_unit
            )
        })?;
        if (0..stage_bytes.len().saturating_sub(TRUST_SIZE - 1))
            .step_by(8)
            .any(|off| stage_bytes[off..off + TRUST_SIZE] == trust_placeholder)
        {
            return Err(format!(
                "unpatched trust placeholder found in FFS stage '{}'",
                self.stage_unit,
            ));
        }

        // 4. Patch the 56-byte PrologConfig header in the prolog.
        let cfg_off = elf_symbol_flash_offset(
            stage_elf,
            "_fstart_prolog_config",
            cfg.prolog.base,
            cfg.prolog.size,
        )?
        .ok_or("missing _fstart_prolog_config in prolog")?;
        let cfg_flash_off = prolog_off + cfg_off;
        let fields = [
            PROLOG_CONFIG_MAGIC,
            region_base,
            cfg.region_size,
            entry_ffs_off,
            body_len,
            cfg.body_entry,
            cfg.prolog_ram.base,
        ];
        if cfg_flash_off + fields.len() * 8 > flash.len() {
            return Err("prolog config patch exceeds flash bounds".into());
        }
        for (i, val) in fields.iter().enumerate() {
            let off = cfg_flash_off + i * 8;
            flash[off..off + 8].copy_from_slice(&val.to_le_bytes());
        }

        notes.push(format!(
            "x86 prolog+body flash: region={region_base:#x}+{:#x}, body={body_len:#x} bytes at FFS entry '{}' (region+{entry_ffs_off:#x}, phys={body_phys:#x}, flash+{body_flash_off:#x}), entry={:#x}, prolog_ram={:#x}+{:#x}, prolog_cfg={:#x}",
            cfg.region_size,
            self.stage_unit,
            cfg.body_entry,
            cfg.prolog_ram.base,
            cfg.prolog_ram.size,
            flash_base + cfg_flash_off as u64,
        ));
        Ok((flash, notes))
    }
}

/// The offset of the FFS's own anchor: the `FSTART01` block whose total
/// image size and anchor offset fields describe this image.
fn ffs_anchor_offset(ffs: &[u8]) -> Option<usize> {
    use fstart_core::ffs::{LOCATOR_MAGIC, LocatorBlock};
    use zerocopy::FromBytes;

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

fn elf_symbol_flash_offset(
    elf: &[u8],
    symbol: &str,
    flash_base: u64,
    flash_size: u64,
) -> Result<Option<usize>, String> {
    use object::{Object, ObjectSymbol};
    let file = object::File::parse(elf).map_err(|e| format!("failed to parse stage ELF: {e}"))?;
    Ok(file.symbols().find_map(|sym| {
        let address = sym.address();
        (sym.name() == Ok(symbol) && (flash_base..flash_base + flash_size).contains(&address))
            .then(|| (address - flash_base) as usize)
    }))
}

/// Overlay the file-backed `PT_LOAD` segments of `elf` that lie in the
/// flash at their physical addresses. A zero overlay means a mis-linked
/// ELF or a wrong base and would silently produce a flash without reset
/// vector, so it is an error.
fn overlay_elf_segments(
    elf: &[u8],
    path: &Path,
    flash: &mut [u8],
    flash_base: u64,
) -> Result<(), String> {
    let flash_end = flash_base + flash.len() as u64;
    overlay_elf_segments_range(elf, path, flash, flash_base, flash_base, flash_end)
}

fn overlay_elf_segments_range(
    elf: &[u8],
    path: &Path,
    flash: &mut [u8],
    flash_base: u64,
    range_start: u64,
    range_end: u64,
) -> Result<(), String> {
    let mut overlaid = 0u32;
    for segment in crate::assemble::elf_load_segments(elf, path)? {
        if segment.filesz == 0 {
            continue;
        }
        let end = segment
            .paddr
            .checked_add(segment.filesz)
            .ok_or("stage ELF segment address overflow")?;
        if end <= range_start || segment.paddr >= range_end {
            continue;
        }
        if segment.paddr < range_start || end > range_end {
            return Err(format!(
                "stage ELF segment [{:#x}..{end:#x}) straddles [{range_start:#x}..{range_end:#x}) in {}",
                segment.paddr,
                path.display()
            ));
        }
        let source = usize::try_from(segment.offset)
            .ok()
            .zip(usize::try_from(segment.filesz).ok())
            .and_then(|(start, size)| elf.get(start..start.checked_add(size)?))
            .ok_or_else(|| {
                format!(
                    "stage ELF segment exceeds file size: offset {:#x}, size {:#x}",
                    segment.offset, segment.filesz
                )
            })?;
        let destination = (segment.paddr - flash_base) as usize;
        flash[destination..destination + source.len()].copy_from_slice(source);
        overlaid += 1;
    }
    if overlaid == 0 {
        return Err(format!(
            "no flash PT_LOAD segments overlaid in [{range_start:#x}..{range_end:#x}) from {}",
            path.display()
        ));
    }
    Ok(())
}

/// Copy the finalized FFS trust policy over the stage's placeholder trust
/// block. The ELF overlay carries linked placeholder bytes, but runtime
/// reads its expected keys from linked code, so the ROM copy must carry
/// the policy the image builder finalized. Returns the patched offset.
fn patch_stage_trust(flash: &mut [u8], ffs: &[u8]) -> Result<usize, String> {
    let mut placeholder = [0u8; TRUST_SIZE];
    TrustBlock::placeholder().write_to(&mut placeholder);
    let trust = (0..ffs.len().saturating_sub(TRUST_SIZE - 1))
        .step_by(8)
        .filter_map(|offset| {
            let window = &ffs[offset..offset + TRUST_SIZE];
            if window == placeholder {
                return None;
            }
            TrustBlock::parse(window).filter(|block| block.key_count > 0)
        })
        .next()
        .ok_or("no finalized trust block found in the FFS image")?;
    let mut patched = [0u8; TRUST_SIZE];
    trust.write_to(&mut patched);
    let destination = (0..flash.len().saturating_sub(TRUST_SIZE - 1))
        .step_by(8)
        .find(|&offset| flash[offset..offset + TRUST_SIZE] == placeholder)
        .ok_or("stage trust placeholder not found in the x86 flash")?;
    flash[destination..destination + TRUST_SIZE].copy_from_slice(&patched);
    Ok(destination)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_uses_the_physical_load_address() {
        let flash_base = 0xff00_0000u64;
        let paddr = flash_base + 0x20;
        // One PT_LOAD whose RAM vaddr differs from its flash paddr.
        let elf64 = {
            let mut elf = vec![0u8; 0x104];
            elf[32..40].copy_from_slice(&64u64.to_le_bytes()); // e_phoff
            elf[54..56].copy_from_slice(&56u16.to_le_bytes()); // e_phentsize
            elf[56..58].copy_from_slice(&1u16.to_le_bytes()); // e_phnum
            let ph = 64;
            elf[ph..ph + 4].copy_from_slice(&1u32.to_le_bytes());
            elf[ph + 8..ph + 16].copy_from_slice(&0x100u64.to_le_bytes());
            elf[ph + 16..ph + 24].copy_from_slice(&0x0100_0000u64.to_le_bytes());
            elf[ph + 24..ph + 32].copy_from_slice(&paddr.to_le_bytes());
            elf[ph + 32..ph + 40].copy_from_slice(&4u64.to_le_bytes());
            (2, elf)
        };
        let elf32 = {
            let mut elf = vec![0u8; 0x104];
            elf[28..32].copy_from_slice(&52u32.to_le_bytes()); // e_phoff
            elf[42..44].copy_from_slice(&32u16.to_le_bytes()); // e_phentsize
            elf[44..46].copy_from_slice(&1u16.to_le_bytes()); // e_phnum
            let ph = 52;
            elf[ph..ph + 4].copy_from_slice(&1u32.to_le_bytes());
            elf[ph + 4..ph + 8].copy_from_slice(&0x100u32.to_le_bytes());
            elf[ph + 8..ph + 12].copy_from_slice(&0x0100_0000u32.to_le_bytes());
            elf[ph + 12..ph + 16].copy_from_slice(&(paddr as u32).to_le_bytes());
            elf[ph + 16..ph + 20].copy_from_slice(&4u32.to_le_bytes());
            (1, elf)
        };
        for (class, mut elf) in [elf64, elf32] {
            elf[0..4].copy_from_slice(b"\x7fELF");
            elf[4] = class;
            elf[5] = 1; // little-endian
            elf[6] = 1; // EV_CURRENT
            elf[0x100..0x104].copy_from_slice(b"data");
            let mut flash = vec![0xff; 0x100];
            overlay_elf_segments(&elf, Path::new("stage.elf"), &mut flash, flash_base).unwrap();
            assert_eq!(&flash[0x20..0x24], b"data");
        }
    }
}
