//! Build, verify, and package all redistributable release outputs.
//!
//! Replaces the former `ci/build-distribution.sh` shell wrapper with typed
//! Rust orchestration in `fstart-release`.

use crate::{Result, sdk};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

pub(super) struct Options {
    pub shards: Option<PathBuf>,
    pub bl31: PathBuf,
}

fn run(cmd: &mut Command, label: &str) -> Result<()> {
    let status = cmd.status().map_err(|e| format!("{label}: {e}"))?;
    if !status.success() {
        return Err(format!("{label} failed with {status}").into());
    }
    Ok(())
}

fn git_output(root: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git").current_dir(root).args(args).output()?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed ({}): {}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

pub(super) fn build(options: Options) -> Result<()> {
    let root = env::current_dir()?;
    if !root.join("Cargo.toml").is_file() {
        return Err("run `fstart-release build-distribution` from the repository root".into());
    }
    if !options.bl31.is_file() {
        return Err(format!(
            "missing AArch64 TF-A binary {} (set QEMU_BL31 or pass --bl31, or build via `nix build .#boot-assets`)",
            options.bl31.display()
        )
        .into());
    }

    let source_date_epoch = git_output(&root, &["show", "-s", "--format=%ct", "HEAD"])?;
    let revision = git_output(&root, &["rev-parse", "HEAD"])?;
    let out = root.join("target/distribution");
    let web_out = root.join("target/image-web");

    for dir in [&out, &web_out] {
        if dir.exists() {
            fs::remove_dir_all(dir)?;
        }
        fs::create_dir_all(dir)?;
    }

    run(
        Command::new("cargo")
            .current_dir(&root)
            .env("SOURCE_DATE_EPOCH", &source_date_epoch)
            .args([
                "build",
                "--locked",
                "--release",
                "-p",
                "fbuild",
                "-p",
                "fstart-amdfw-tools",
                "-p",
                "fstart-release",
            ]),
        "cargo build release tools",
    )?;

    let fbuild = root.join("target/release/fbuild");
    if let Some(shards_dir) = &options.shards {
        let mut shard_paths = Vec::new();
        for entry in fs::read_dir(shards_dir)? {
            shard_paths.push(entry?.path());
        }
        shard_paths.sort();
        if shard_paths.is_empty() {
            return Err(format!("no shard directories found in {}", shards_dir.display()).into());
        }
        let mut cmd = Command::new(&fbuild);
        cmd.current_dir(&root)
            .env("SOURCE_DATE_EPOCH", &source_date_epoch)
            .args(["merge-bundles", "--out"])
            .arg(&out)
            .args(["--revision", &revision])
            .args(&shard_paths);
        run(&mut cmd, "fbuild merge-bundles")?;
    } else {
        let mut cmd = Command::new(&fbuild);
        cmd.current_dir(&root)
            .env("SOURCE_DATE_EPOCH", &source_date_epoch)
            .args(["bundle", "--out"])
            .arg(&out)
            .args(["--revision", &revision]);
        let seabios_src = root.join("target/seabios-src");
        if seabios_src.is_dir() {
            let seabios_out = root.join("target/seabios");
            run(
                Command::new("ci/payloads/seabios/build.sh")
                    .current_dir(&root)
                    .env("SOURCE_DATE_EPOCH", &source_date_epoch)
                    .arg(&seabios_src)
                    .arg(&seabios_out),
                "build SeaBIOS",
            )?;
            cmd.arg("--seabios").arg(&seabios_out);
        }
        run(&mut cmd, "fbuild bundle")?;
    }

    run(
        Command::new(&fbuild)
            .current_dir(&root)
            .env("SOURCE_DATE_EPOCH", &source_date_epoch)
            .args(["web", "build", "--node", "--revision", &revision, "--out"])
            .arg(&web_out),
        "fbuild web build",
    )?;

    run(
        Command::new("node").current_dir(&root).args([
            "--test",
            "tools/image-web/proxy/worker.test.mjs",
            "tools/image-web/client.test.mjs",
        ]),
        "node web unit tests",
    )?;

    run(
        Command::new("cargo")
            .current_dir(&root)
            .args(["test", "--locked", "-p", "fstart-release"]),
        "cargo test fstart-release",
    )?;

    run(
        Command::new("node")
            .current_dir(&root)
            .env("FSTART_TEST_BL31", &options.bl31)
            .env("FSTART_REQUIRE_SLOT_CASES", "requires-lock")
            .env("FSTART_REQUIRE_BANKED_CASE", "1")
            .arg("ci/test-web.mjs")
            .arg(&out)
            .arg(web_out.join("node/fstart_image_web.js"))
            .arg(&fbuild),
        "node ci/test-web.mjs",
    )?;

    sdk::archive(&web_out, &out.join("image-web.zip"))?;

    run(
        Command::new("tar")
            .current_dir(&root)
            .args(["-C", "target/release", "-czf"])
            .arg(out.join("host-tools-linux-x86_64.tar.gz"))
            .args(["fbuild", "fstart-amdfw"]),
        "tar host-tools-linux-x86_64.tar.gz",
    )?;

    // Node bindings are test-only, not part of the Pages deployment.
    let node_dir = web_out.join("node");
    if node_dir.exists() {
        fs::remove_dir_all(&node_dir)?;
    }

    Ok(())
}
