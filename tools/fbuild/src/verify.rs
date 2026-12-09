//! One command for what a change must pass before review (`fbuild verify`).
//!
//! `fast` is the host part of CI's `boards` and `test` jobs, with CI's
//! warning policy; `full` adds the `miri` and `kani` jobs. Board builds and QEMU boots stay with
//! `fbuild build-boards` and `fbuild boot-test`, which take the boards a
//! change touches. Every step runs even after an earlier one failed.

use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Tier {
    /// Formatting, Clippy, host tests and `fbuild checks`.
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
    let mut steps = vec![
        Step::Cargo(&["fmt", "--all", "--", "--check"]),
        Step::Cargo(&["ffmt", "--check"]),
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
    if tier == Tier::Full {
        steps.extend([Step::Miri, Step::Kani]);
    }
    steps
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
    let failed: Vec<String> = steps
        .iter()
        .filter_map(|step| {
            println!("==> {}", step.name());
            step.run(&root).err().map(|error| {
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
