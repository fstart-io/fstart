//! One command for what a change must pass before review (`fbuild verify`),
//! and the steps CI runs for it: its `boards` job runs `format`, its `test`
//! job `host`, so the two lists cannot drift.
//!
//! `fast` is both, with CI's warning policy; `full` adds what the `miri` and
//! `kani` jobs run. Board builds and QEMU boots stay with `fbuild
//! build-boards` and `fbuild boot-test`, which take the boards a change
//! touches. Every step runs even after an earlier one failed.

use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Tier {
    /// Formatting and register layout (CI's `boards` job).
    Format,
    /// Clippy, host tests, the i686 ramstage check and `fbuild checks`
    /// (CI's `test` job).
    Host,
    /// `format` and `host`.
    Fast,
    /// `fast`, then Miri and the Kani proofs.
    Full,
}

enum Step {
    Cargo(&'static [&'static str]),
    Checks,
    Miri,
    Kani,
}

impl Step {
    fn name(&self) -> String {
        match self {
            Self::Cargo(args) => format!("cargo {}", args.join(" ")),
            Self::Checks => "fbuild checks".into(),
            Self::Miri => "fbuild miri".into(),
            Self::Kani => "fbuild kani".into(),
        }
    }

    fn run(&self, root: &std::path::Path) -> Result<(), String> {
        match self {
            Self::Cargo(args) => {
                let status = Command::new("cargo")
                    .args(*args)
                    .current_dir(root)
                    .status()
                    .map_err(|e| format!("failed to launch cargo: {e}"))?;
                status.success().then_some(()).ok_or(status.to_string())
            }
            Self::Checks => crate::checks::run(false),
            Self::Miri => crate::miri::run(false, &[]),
            Self::Kani => crate::kani::run(None, false, &[]),
        }
    }
}

fn steps(tier: Tier) -> Vec<Step> {
    let format = [
        Step::Cargo(&["fmt", "--all", "--", "--check"]),
        Step::Cargo(&["ffmt", "--check"]),
    ];
    let host = [
        // What `cargo test` builds: the host libraries and tools with their
        // default features, tests included.
        Step::Cargo(&["clippy", "--all-targets"]),
        Step::Cargo(&["test"]),
        // Shared Intel ramstage code must not depend on x86_64-only drivers.
        Step::Cargo(&[
            "fbuild",
            "check",
            "lenovo-t60",
            "--release",
            "--stage",
            "ramstage",
            "--payload",
            "halt",
        ]),
        Step::Checks,
    ];
    match tier {
        Tier::Format => format.into(),
        Tier::Host => host.into(),
        Tier::Fast => format.into_iter().chain(host).collect(),
        Tier::Full => format
            .into_iter()
            .chain(host)
            .chain([Step::Miri, Step::Kani])
            .collect(),
    }
}

/// Run every step of `tier`, or list them.
pub fn run(tier: Tier, list: bool) -> Result<(), String> {
    let steps = steps(tier);
    if list {
        for step in &steps {
            println!("{}", step.name());
        }
        return Ok(());
    }
    let root = crate::build_board::workspace_root()?;
    // CI's warning policy (.github/workflows/ci.yml), for every Cargo run
    // below, including those of checks, Miri and Kani.
    // SAFETY: set before any thread of this process starts.
    unsafe {
        std::env::set_var("CARGO_UNSTABLE_WARNINGS", "true");
        std::env::set_var("CARGO_BUILD_WARNINGS", "deny");
    }
    let github = std::env::var_os("GITHUB_ACTIONS").is_some();
    let failed: Vec<String> = steps
        .iter()
        .filter_map(|step| {
            // `fbuild checks` and the others group their own output.
            let group = github && matches!(step, Step::Cargo(_));
            if group {
                println!("::group::{}", step.name());
            } else {
                println!("==> {}", step.name());
            }
            let result = step.run(&root);
            if group {
                println!("::endgroup::");
            }
            result.err().map(|error| {
                if github {
                    println!(
                        "::error title=fbuild verify::{} failed: {error}",
                        step.name()
                    );
                }
                eprintln!("FAIL {}: {error}", step.name());
                step.name()
            })
        })
        .collect();
    if failed.is_empty() {
        println!("verify {tier:?}: all {} step(s) passed", steps.len());
        Ok(())
    } else {
        Err(format!("verify failed: {}", failed.join(", ")))
    }
}
