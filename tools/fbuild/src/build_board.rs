use fstart_image_build::elf::{LoadSegment, load_segments};
use std::fs;
use std::path::{Path, PathBuf};

#[cfg(test)]
#[path = "layout_linker_tests.rs"]
mod layout_linker_tests;

pub struct BuildResult {
    pub stages: Vec<fstart_image_build::StageBinary>,
    /// Every unit's outputs by kind (`elf`, `flat`, SMM images, ABI
    /// headers), as `fbuild bundle` publishes them.
    pub artifacts: std::collections::BTreeMap<String, std::collections::BTreeMap<String, PathBuf>>,
}

impl BuildResult {
    pub fn primary_binary(&self) -> &fstart_image_build::StageBinary {
        &self.stages[0]
    }
}

pub fn workspace_root() -> Result<PathBuf, String> {
    if let Ok(root) = std::env::var("FSTART_WORKSPACE_ROOT") {
        return Ok(PathBuf::from(root));
    }

    let mut dir = std::env::current_dir().map_err(|e| format!("no cwd: {e}"))?;
    loop {
        let cargo_toml = dir.join("Cargo.toml");
        if cargo_toml.exists() {
            let contents =
                std::fs::read_to_string(&cargo_toml).map_err(|e| format!("read error: {e}"))?;
            if contents.contains("[workspace]") {
                return Ok(dir);
            }
        }
        if !dir.pop() {
            return Err("could not find workspace root".to_string());
        }
    }
}

/// Query `rustc -vV` from `root` and return its host target triple.
pub(crate) fn host_target(root: &Path) -> Result<String, String> {
    let output = std::process::Command::new("rustc")
        .current_dir(root)
        .arg("-vV")
        .output()
        .map_err(|e| format!("query host compiler: {e}"))?;
    if !output.status.success() {
        return Err("cannot query selected Rust host toolchain".into());
    }
    let version = String::from_utf8(output.stdout).map_err(|e| e.to_string())?;
    version
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .map(str::to_owned)
        .ok_or_else(|| "rustc did not report its host target".into())
}

#[cfg(test)]
pub(crate) fn write_flat_binary(elf_path: &Path, bin_path: &Path) -> Result<(), String> {
    write_flat_binary_in_span(elf_path, bin_path, None)
}

/// Flatten file-backed `PT_LOAD` segments of `elf_path` into `bin_path`.
///
/// When `span` is `Some`, only segments contained in `span` are flattened
/// (for split prolog+body ELFs, `stored[0]` selects the body without the RO
/// prolog).
pub(crate) fn write_flat_binary_in_span(
    elf_path: &Path,
    bin_path: &Path,
    span: Option<fstart_image_build::plan::Span>,
) -> Result<(), String> {
    let elf_data = fs::read(elf_path)
        .map_err(|e| format!("failed to read ELF {}: {e}", elf_path.display()))?;
    let load_segments: Vec<LoadSegment> = load_segments(&elf_data, elf_path)?
        .into_iter()
        .filter(|segment| {
            segment.filesz != 0
                && span.is_none_or(|span| span.contains(segment.paddr, segment.filesz))
        })
        .collect();

    let min_paddr = load_segments
        .iter()
        .map(|segment| segment.paddr)
        .min()
        .ok_or_else(|| format!("no loadable file-backed segments in {}", elf_path.display()))?;
    let max_paddr = load_segments
        .iter()
        .map(|segment| segment.paddr.saturating_add(segment.filesz))
        .max()
        .unwrap_or(min_paddr);
    let len = max_paddr
        .checked_sub(min_paddr)
        .and_then(|len| usize::try_from(len).ok())
        .ok_or_else(|| {
            format!(
                "flat binary address range is too large in {}",
                elf_path.display()
            )
        })?;

    let mut flat = vec![0u8; len];
    for segment in &load_segments {
        let start = usize::try_from(segment.paddr - min_paddr)
            .map_err(|_| format!("segment offset is too large in {}", elf_path.display()))?;
        let size = usize::try_from(segment.filesz)
            .map_err(|_| format!("segment size is too large in {}", elf_path.display()))?;
        let file_start = usize::try_from(segment.offset)
            .map_err(|_| format!("segment file offset is too large in {}", elf_path.display()))?;
        let file_end = file_start
            .checked_add(size)
            .ok_or_else(|| format!("segment file range overflows in {}", elf_path.display()))?;
        if file_end > elf_data.len() {
            return Err(format!(
                "PT_LOAD at {:#x} extends past EOF in {}",
                segment.paddr,
                elf_path.display()
            ));
        }
        flat[start..start + size].copy_from_slice(&elf_data[file_start..file_end]);
    }

    fs::write(bin_path, flat)
        .map_err(|e| format!("failed to write flat binary {}: {e}", bin_path.display()))
}
