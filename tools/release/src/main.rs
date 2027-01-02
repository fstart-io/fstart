//! Trusted CI-side tooling. Downloaded artifacts are data, never executables.
mod archive;
mod distribution;
mod nightly;
mod sdk;

use clap::{Parser, Subcommand};
use std::{path::PathBuf, process::Command};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Parser)]
#[command(about = "Publish verified CI artifacts and package the browser SDK")]
struct Cli {
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Print the revision the next nightly is built from (the newest master
    /// push whose CI passed), or nothing when it has a nightly already.
    Pending {
        #[arg(long, env = "GITHUB_REPOSITORY", default_value = "fstart-io/fstart")]
        repo: String,
    },
    /// Build, verify, and package all redistributable outputs into
    /// `target/distribution` and `target/image-web`.
    BuildDistribution {
        /// Directory of sharded `fbuild bundle` outputs to merge instead of
        /// building every board serially.
        #[arg(long, env = "FSTART_BUNDLE_SHARDS")]
        shards: Option<String>,
        /// AArch64 TF-A `bl31.bin` used for banked parity tests.
        #[arg(long, env = "QEMU_BL31", default_value = "result/aarch64/bl31.bin")]
        bl31: PathBuf,
    },
    /// Verify a built distribution and upload it as a draft nightly release,
    /// printing its tag (or nothing if the revision already has a nightly).
    Stage {
        #[arg(long, env = "GITHUB_REPOSITORY", default_value = "fstart-io/fstart")]
        repo: String,
        /// `fstart-release build-distribution`'s output (`target/distribution`).
        #[arg(long)]
        distribution: PathBuf,
        /// The commit the distribution was built from.
        #[arg(long)]
        revision: String,
        /// The workflow run that built it.
        #[arg(long, env = "GITHUB_RUN_ID")]
        run_id: u64,
    },
    /// Promote a staged nightly draft (if `--tag` is given) to published, then
    /// expire managed nightly releases. Without `--tag`, only expire.
    Promote {
        #[arg(long, env = "GITHUB_REPOSITORY", default_value = "fstart-io/fstart")]
        repo: String,
        /// Tag of the staged draft release to promote.
        #[arg(long)]
        tag: Option<String>,
    },
    /// ZIP/DEFLATE the Pages SDK, excluding test-only Node bindings.
    PackSdk {
        #[arg(long)]
        root: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Add the web assemblers of older bundle formats, from their newest
    /// published release, to the Pages site in `out`.
    ArchiveSites {
        #[arg(long, env = "GITHUB_REPOSITORY", default_value = "fstart-io/fstart")]
        repo: String,
        /// The release proxy the archived sites download through.
        #[arg(long)]
        proxy: String,
        #[arg(long)]
        out: PathBuf,
    },
    /// Open or update an issue when the nightly workflow fails.
    ReportFailure {
        #[arg(long, env = "GITHUB_REPOSITORY", default_value = "fstart-io/fstart")]
        repo: String,
        /// The failed workflow run id.
        #[arg(long, env = "GITHUB_RUN_ID")]
        run_id: u64,
        /// The commit the nightly tried to build, if `pending` succeeded.
        #[arg(long)]
        revision: Option<String>,
        /// Failed job names (repeatable).
        #[arg(long = "failed-job")]
        failed_jobs: Vec<String>,
    },
}

fn gh(args: &[&str]) -> Result<String> {
    let output = Command::new("gh").args(args).output()?;
    if !output.status.success() {
        return Err(format!(
            "gh failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Action::Pending { repo } => {
            if let Some(revision) = nightly::pending(&repo, &mut gh)? {
                println!("{revision}");
            }
            Ok(())
        }
        Action::BuildDistribution { shards, bl31 } => distribution::build(distribution::Options {
            shards: shards.filter(|s| !s.is_empty()).map(PathBuf::from),
            bl31,
        }),
        Action::Stage {
            repo,
            distribution,
            revision,
            run_id,
        } => {
            if let Some(tag) = nightly::stage(
                &repo,
                time::OffsetDateTime::now_utc(),
                &mut gh,
                nightly::Built {
                    directory: &distribution,
                    revision: &revision,
                    run_id,
                },
            )? {
                println!("{tag}");
            }
            Ok(())
        }
        Action::Promote { repo, tag } => nightly::publish(
            &repo,
            time::OffsetDateTime::now_utc(),
            &mut gh,
            tag.as_deref().filter(|s| !s.is_empty()),
        ),
        Action::PackSdk { root, out } => sdk::archive(&root, &out),
        Action::ArchiveSites { repo, proxy, out } => archive::sites(&repo, &proxy, &out, &mut gh),
        Action::ReportFailure {
            repo,
            run_id,
            revision,
            failed_jobs,
        } => nightly::report_failure(
            &repo,
            run_id,
            revision.as_deref().filter(|s| !s.is_empty()),
            &failed_jobs,
            &mut gh,
        ),
    }
}
