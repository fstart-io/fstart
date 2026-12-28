//! Nightly checks run the distribution's own assembler, never a source build.
//! Keep this job separate from the release tool and its write permissions.
mod amd;
mod aspeed;
mod distribution;
mod intel;
mod runner;

use clap::Parser;
use runner::Case;
use std::{fs, io::Write, path::PathBuf, thread, time::Instant};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Parser)]
#[command(about = "Boot a trusted nightly distribution in femu (executes its bundled fbuild)")]
struct Options {
    #[arg(long)]
    distribution: PathBuf,
    /// Directory containing femu and examples/with-ifd.
    #[arg(long)]
    femu_dir: PathBuf,
    /// Nix femu-assets output: SPD data, boot sectors, ARM ELF and UEFI disk.
    #[arg(long)]
    assets: PathBuf,
    #[arg(long, default_value = "target/femu-logs")]
    logs: PathBuf,
}

type Scenario = (&'static str, fn(&Case) -> Result);
const CASES: &[Scenario] = &[
    ("x60", intel::x60),
    ("x60_crabios", intel::x60_crabios),
    ("x61", intel::x61),
    ("x220", intel::x220),
    ("mj11_bmc", aspeed::mj11),
    ("kommando_bmc", aspeed::kommando),
    ("variables", intel::variables),
    ("mj11_host", amd::mj11),
    ("mj11_crabios", amd::mj11_crabios),
    ("s8030", amd::s8030),
    ("s8040", amd::s8040),
    ("s4056", amd::s4056),
];

fn main() -> Result {
    let options = Options::parse();
    fs::create_dir_all(&options.logs)?;
    let tmp = tempfile::tempdir()?;
    let dist = distribution::Distribution::open(&options, tmp.path())?;
    // Each case owns its temporary images. Only the original read-only disk
    // is shared. Missing UEFI assets fail their users, not unrelated boards.
    let failed = thread::scope(|scope| {
        let workers: Vec<_> = CASES
            .iter()
            .map(|&(name, run)| {
                let case = Case::new(&dist, name);
                let task = scope.spawn(move || {
                    let start = Instant::now();
                    let result = case.and_then(|case| {
                        run(&case).inspect_err(|error| {
                            let _ = writeln!(&case.log, "\nFAIL {name}: {error}");
                        })
                    });
                    (result, start.elapsed().as_secs())
                });
                (name, task)
            })
            .collect();
        let mut failed = Vec::new();
        for (name, task) in workers {
            let (result, seconds) = task
                .join()
                .unwrap_or_else(|_| (Err("boot worker panicked".into()), 0));
            match result {
                Ok(()) => println!("PASS {name} ({seconds}s)"),
                Err(error) => {
                    failed.push(name);
                    eprintln!("FAIL {name} ({seconds}s): {error}");
                    if let Ok(bytes) = fs::read(options.logs.join(format!("{name}.log"))) {
                        let text = String::from_utf8_lossy(&bytes);
                        let lines: Vec<_> = text.lines().collect();
                        eprintln!("{}", lines[lines.len().saturating_sub(40)..].join("\n"));
                    }
                }
            }
        }
        failed
    });
    if !failed.is_empty() {
        return Err(format!(
            "failed: {} (logs: {})",
            failed.join(", "),
            options.logs.display()
        )
        .into());
    }
    Ok(())
}
