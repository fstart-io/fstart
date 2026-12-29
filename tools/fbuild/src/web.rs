//! `fbuild web`: build the browser firmware assembler (`fstart-image-web` WASM)
//! and launch `tools/image-web/dev-server.mjs` locally.

use crate::payload::PayloadChoice;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub struct WebOptions<'a> {
    pub port: u16,
    pub dist: Option<&'a Path>,
    pub boards: &'a [String],
    pub payload: Option<PayloadChoice>,
    pub debug: bool,
    pub no_build: bool,
}

pub struct WebBuildOptions<'a> {
    pub out: &'a Path,
    pub node: bool,
    pub revision: Option<&'a str>,
    pub debug: bool,
}

/// Build the static browser firmware assembler site into `opts.out`
/// (`pkg/`, `www/*`, `client.mjs`, `sdk.json`, `.nojekyll`), plus Node
/// bindings under `node/` when `opts.node` is set.
pub fn build(opts: WebBuildOptions<'_>) -> Result<(), String> {
    let root = crate::build_board::workspace_root()?;
    let root = std::path::absolute(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    let target_dir = cargo_target_dir(&root)?;
    let out = std::path::absolute(opts.out).map_err(|e| format!("{}: {e}", opts.out.display()))?;
    let revision = opts
        .revision
        .map(str::to_owned)
        .unwrap_or_else(|| git_revision(&root));
    build_site(&root, &target_dir, &out, opts.debug, opts.node, &revision)
}

pub fn run(opts: WebOptions<'_>) -> Result<(), String> {
    let root = crate::build_board::workspace_root()?;
    let root = std::path::absolute(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    let target_dir = cargo_target_dir(&root)?;
    let site = target_dir.join("image-web");

    // Validate explicit `--dist` up front before spending time building WASM.
    let explicit_dist = opts
        .dist
        .map(|dist| {
            let abs = std::path::absolute(dist).map_err(|e| format!("{}: {e}", dist.display()))?;
            let catalog = abs.join("catalog.json");
            if !catalog.is_file() {
                return Err(format!(
                    "--dist {} does not contain catalog.json",
                    abs.display()
                ));
            }
            Ok(abs)
        })
        .transpose()?;

    if !opts.no_build {
        let revision = git_revision(&root);
        build_site(&root, &target_dir, &site, opts.debug, false, &revision)?;
    } else {
        for required in [
            "index.html",
            "pkg/fstart_image_web.js",
            "pkg/fstart_image_web_bg.wasm",
        ] {
            if !site.join(required).is_file() {
                return Err(format!(
                    "{} is missing {required}; re-run without --no-build",
                    site.display()
                ));
            }
        }
    }

    let dist_arg: String = if let Some(dist) = explicit_dist {
        dist.to_string_lossy().into_owned()
    } else if !opts.boards.is_empty() {
        let dist = target_dir.join("distribution-local");
        if dist.exists() {
            fs::remove_dir_all(&dist).map_err(|e| format!("{}: {e}", dist.display()))?;
        }
        let revision = git_revision(&root);
        crate::bundle::export(&dist, &revision, opts.boards, opts.payload, None)?;
        dist.to_string_lossy().into_owned()
    } else {
        "-".into()
    };

    let server = root.join("tools/image-web/dev-server.mjs");
    let mut cmd = Command::new("node");
    cmd.arg(&server)
        .arg(&site)
        .arg(&dist_arg)
        .arg(opts.port.to_string())
        .current_dir(&root);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = cmd.exec();
        Err(format!("failed to exec node {}: {err}", server.display()))
    }
    #[cfg(not(unix))]
    {
        let status = cmd
            .status()
            .map_err(|e| format!("failed to launch node {}: {e}", server.display()))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("dev-server exited with {status}"))
        }
    }
}

fn cargo_target_dir(root: &Path) -> Result<PathBuf, String> {
    let env_dir = std::env::var_os("CARGO_TARGET_DIR")
        .filter(|d| !d.is_empty())
        .or_else(|| std::env::var_os("CARGO_BUILD_TARGET_DIR").filter(|d| !d.is_empty()));
    match env_dir {
        Some(dir) => {
            let path = PathBuf::from(dir);
            if path.is_absolute() {
                Ok(path)
            } else {
                std::path::absolute(root.join(path)).map_err(|e| e.to_string())
            }
        }
        None => Ok(root.join("target")),
    }
}

fn build_site(
    root: &Path,
    target_dir: &Path,
    site: &Path,
    debug: bool,
    node: bool,
    revision: &str,
) -> Result<(), String> {
    let wasm_bindgen = find_wasm_bindgen()?;
    let profile = if debug { "debug" } else { "release" };

    let mut cargo = Command::new("cargo");
    cargo
        .args([
            "build",
            "--locked",
            "--target",
            "wasm32-unknown-unknown",
            "-p",
            "fstart-image-web",
        ])
        .arg("--target-dir")
        .arg(target_dir)
        .current_dir(root);
    if !debug {
        cargo.arg("--release");
    }
    let status = cargo
        .status()
        .map_err(|e| format!("failed to run cargo build for fstart-image-web: {e}"))?;
    if !status.success() {
        return Err(format!("cargo build fstart-image-web failed ({status})"));
    }

    let wasm = target_dir
        .join("wasm32-unknown-unknown")
        .join(profile)
        .join("fstart_image_web.wasm");
    run_wasm_bindgen(&wasm_bindgen, "web", &site.join("pkg"), &wasm, root)?;
    if node {
        run_wasm_bindgen(&wasm_bindgen, "nodejs", &site.join("node"), &wasm, root)?;
    }

    let web_dir = root.join("tools/image-web");
    for entry in fs::read_dir(web_dir.join("www"))
        .map_err(|e| format!("{}: {e}", web_dir.join("www").display()))?
    {
        let entry = entry.map_err(|e| e.to_string())?;
        let src = entry.path();
        if src.is_file() {
            copy_asset(&src, &site.join(entry.file_name()))?;
        }
    }
    copy_asset(&web_dir.join("client.mjs"), &site.join("client.mjs"))?;

    let sdk = serde_json::json!({
        "format_version": 1,
        "bundle_format_version": fstart_image_build::bundle::VERSION,
        "revision": revision,
        "bindings": "pkg/fstart_image_web.js",
        "client": "client.mjs",
    });
    fs::write(
        site.join("sdk.json"),
        format!(
            "{}\n",
            serde_json::to_string(&sdk).map_err(|e| e.to_string())?
        ),
    )
    .map_err(|e| format!("{}: {e}", site.join("sdk.json").display()))?;
    fs::write(site.join(".nojekyll"), [])
        .map_err(|e| format!("{}: {e}", site.join(".nojekyll").display()))?;
    Ok(())
}

fn run_wasm_bindgen(
    wasm_bindgen: &Path,
    target: &str,
    out_dir: &Path,
    wasm: &Path,
    root: &Path,
) -> Result<(), String> {
    fs::create_dir_all(out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let status = Command::new(wasm_bindgen)
        .args(["--target", target, "--out-dir"])
        .arg(out_dir)
        .arg(wasm)
        .current_dir(root)
        .status()
        .map_err(|e| format!("failed to run {}: {e}", wasm_bindgen.display()))?;
    if !status.success() {
        return Err(format!("wasm-bindgen --target {target} failed ({status})"));
    }
    Ok(())
}

fn copy_asset(src: &Path, dst: &Path) -> Result<(), String> {
    if dst.symlink_metadata().is_ok() {
        fs::remove_file(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    }
    fs::copy(src, dst)
        .map(|_| ())
        .map_err(|e| format!("copy {} -> {}: {e}", src.display(), dst.display()))
}

fn find_wasm_bindgen() -> Result<PathBuf, String> {
    if Command::new("wasm-bindgen")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return Ok(PathBuf::from("wasm-bindgen"));
    }
    if let Ok(home) = std::env::var("HOME") {
        let candidate = PathBuf::from(home).join(".cargo/bin/wasm-bindgen");
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(
        "wasm-bindgen not found in PATH or ~/.cargo/bin (install with: cargo install --locked wasm-bindgen-cli --version 0.2.130)"
            .into(),
    )
}

fn git_revision(root: &Path) -> String {
    Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "local".into())
}
