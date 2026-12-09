//! Fuzz the parsers of what users hand the assemblers (`fbuild fuzz`):
//! donor images and ZIPs, AMD directories and APCBs, payload device trees.
//!
//! The targets are `fuzz/fuzz_targets/*.rs`, a cargo-fuzz project outside
//! the firmware workspace. Each runs for a fixed time with its dictionary
//! (`fuzz/dict/TARGET.dict`) and seeds (`fuzz/seeds/TARGET/`); a failing
//! target never stops the ones after it.

use std::path::Path;
use std::process::Command;

fn targets(fuzz: &Path) -> Result<Vec<String>, String> {
    let mut targets: Vec<String> = std::fs::read_dir(fuzz.join("fuzz_targets"))
        .map_err(|e| format!("reading fuzz/fuzz_targets: {e}"))?
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            (path.extension()? == "rs").then(|| path.file_stem()?.to_str().map(str::to_owned))?
        })
        .collect();
    targets.sort();
    Ok(targets)
}

/// Fuzz every target matching `filters` (all without) for `seconds` each,
/// or list them.
pub fn run(seconds: u32, list: bool, filters: &[String]) -> Result<(), String> {
    // libFuzzer takes a zero time limit for none.
    if seconds == 0 {
        return Err("--seconds must be at least 1".into());
    }
    let fuzz = crate::build_board::workspace_root()?.join("fuzz");
    let selected: Vec<String> = targets(&fuzz)?
        .into_iter()
        .filter(|t| filters.is_empty() || filters.iter().any(|f| t.contains(f.as_str())))
        .collect();
    if selected.is_empty() {
        return Err(format!("no fuzz target matches {filters:?}"));
    }
    if list {
        for target in &selected {
            println!("{target}");
        }
        return Ok(());
    }
    let mut failed = Vec::new();
    for target in &selected {
        let mut cmd = Command::new("cargo");
        cmd.current_dir(&fuzz)
            // Debug builds: overflow checks and debug assertions are what
            // catch the offset arithmetic these targets exist for.
            .args(["fuzz", "run", target]);
        // New inputs go to the first corpus, the ignored fuzz/corpus.
        let seeds = fuzz.join("seeds").join(target);
        if seeds.is_dir() {
            let corpus = fuzz.join("corpus").join(target);
            std::fs::create_dir_all(&corpus)
                .map_err(|e| format!("creating {}: {e}", corpus.display()))?;
            cmd.arg(corpus).arg(seeds);
        }
        cmd.arg("--").arg(format!("-max_total_time={seconds}"));
        let dict = fuzz.join("dict").join(format!("{target}.dict"));
        if dict.exists() {
            cmd.arg(format!("-dict={}", dict.display()));
        }
        // sccache cannot wrap the sanitizer builds.
        cmd.env_remove("RUSTC_WRAPPER");
        let status = cmd
            .status()
            .map_err(|e| format!("failed to launch cargo fuzz: {e}"))?;
        if status.success() {
            println!("PASS {target} ({seconds}s)");
        } else {
            eprintln!("FAIL {target}: {status} (reproducer in fuzz/artifacts/{target}/)");
            failed.push(target.as_str());
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("fuzz targets failed: {}", failed.join(", ")))
    }
}
