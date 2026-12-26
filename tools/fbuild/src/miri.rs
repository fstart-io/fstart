//! Miri undefined-behavior checks (`fbuild miri`).
//!
//! Every crate whose host tests exercise `unsafe` code (SMM, the FFS boot
//! path, config space, the console and timestamp buffers, the TPM drivers
//! and log) runs its library tests under Miri. A failing crate never stops
//! the ones after it.

use std::process::Command;
use std::time::Instant;

/// One `cargo miri test` invocation.
#[derive(Debug, Clone, Copy)]
struct Suite {
    package: &'static str,
    features: Features,
    /// Test name filters passed to the harness; empty runs every test.
    tests: &'static [&'static str],
    /// Only meaningful on these host architectures.
    host_arch: Option<&'static [&'static str]>,
    /// Extra `MIRIFLAGS`.
    flags: &'static [&'static str],
}

#[derive(Debug, Clone, Copy)]
enum Features {
    Default,
    All,
    Only(&'static [&'static str]),
}

impl Suite {
    const fn lib(package: &'static str) -> Self {
        Self {
            package,
            features: Features::Default,
            tests: &[],
            host_arch: None,
            flags: &[],
        }
    }

    const fn features(mut self, features: Features) -> Self {
        self.features = features;
        self
    }

    const fn tests(mut self, tests: &'static [&'static str]) -> Self {
        self.tests = tests;
        self
    }

    const fn host_arch(mut self, arches: &'static [&'static str]) -> Self {
        self.host_arch = Some(arches);
        self
    }

    const fn flags(mut self, flags: &'static [&'static str]) -> Self {
        self.flags = flags;
        self
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new("cargo");
        cmd.args(["miri", "test", "--locked", "-p", self.package, "--lib"]);
        match self.features {
            Features::Default => {}
            Features::All => {
                cmd.arg("--all-features");
            }
            Features::Only(features) => {
                cmd.args(["--features", &features.join(",")]);
            }
        }
        if !self.tests.is_empty() {
            cmd.arg("--").args(self.tests);
        }
        // sccache does not wrap Miri's rustc driver.
        cmd.env_remove("RUSTC_WRAPPER");
        // Physical addresses cross the assembly boundary as `u64` (SMM entry
        // parameters, config space bases); permissive provenance still checks
        // Stacked Borrows, alignment, initialization, bounds and data races.
        let ambient = std::env::var("MIRIFLAGS").unwrap_or_default();
        let flags: Vec<&str> = ["-Zmiri-permissive-provenance"]
            .into_iter()
            .chain(self.flags.iter().copied())
            .chain(ambient.split_whitespace())
            .collect();
        cmd.env("MIRIFLAGS", flags.join(" "));
        cmd
    }
}

const SUITES: &[Suite] = &[
    Suite::lib("fstart-smm").features(Features::All),
    Suite::lib("fstart-core"),
    Suite::lib("fstart-options").features(Features::All),
    Suite::lib("fstart-store"),
    Suite::lib("fstart-coreboot"),
    Suite::lib("fstart-ffs"),
    Suite::lib("fstart-load"),
    Suite::lib("fstart-resume"),
    Suite::lib("fstart-fdt"),
    Suite::lib("fstart-log").features(Features::All),
    Suite::lib("fstart-timestamp"),
    // The config-space accessors and register views; the allocator tests go
    // through the same accessors and take minutes each under Miri.
    Suite::lib("fstart-pci").tests(&["ecam::", "overlay::", "register::"]),
    Suite::lib("fstart-driver-tpm"),
    // The transport is `&'static mut`: the tests leak one TPM mock per
    // scenario.
    Suite::lib("fstart-tcg").flags(&["-Zmiri-ignore-leaks"]),
    Suite::lib("fstart-platform-amd")
        .features(Features::Only(&["smm"]))
        .tests(&["smm::store::"]),
    Suite::lib("fstart-arch")
        .features(Features::Only(&["x86_64"]))
        .tests(&["x86::cpu::amd::smm", "x86::cpu::intel::smrr"])
        .host_arch(&["x86_64", "x86"]),
];

fn selected(filters: &[String]) -> Vec<&'static Suite> {
    SUITES
        .iter()
        .filter(|s| filters.is_empty() || filters.iter().any(|f| s.package.contains(f.as_str())))
        .collect()
}

/// Run the Miri suites matching `filters` (all without), or list them.
pub fn run(list: bool, filters: &[String]) -> Result<(), String> {
    let suites = selected(filters);
    if suites.is_empty() {
        return Err(format!("no Miri suite matches {filters:?}"));
    }
    if list {
        for suite in suites {
            println!("{}", suite.package);
        }
        return Ok(());
    }

    let root = crate::build_board::workspace_root()?;
    let mut failed = Vec::new();
    for suite in suites {
        if let Some(arches) = suite.host_arch
            && !arches.contains(&std::env::consts::ARCH)
        {
            println!(
                "SKIP {} (needs a {} host)",
                suite.package,
                arches.join(" or ")
            );
            continue;
        }
        let start = Instant::now();
        let status = suite
            .command()
            .current_dir(&root)
            .status()
            .map_err(|e| format!("failed to launch cargo miri: {e}"))?;
        let elapsed = start.elapsed().as_secs_f64();
        if status.success() {
            println!("PASS {} ({elapsed:.1}s)", suite.package);
        } else {
            eprintln!("FAIL {} ({elapsed:.1}s): {status}", suite.package);
            failed.push(suite.package);
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("Miri failed for: {}", failed.join(", ")))
    }
}
