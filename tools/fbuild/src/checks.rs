//! Architecture policy and extra Cargo checks run by CI (`fbuild checks`).

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Build,
    Clippy,
    Test,
}

/// One Cargo invocation per target.
#[derive(Debug, Clone)]
pub struct Check {
    kind: Kind,
    packages: Vec<String>,
    features: Vec<&'static str>,
    no_default_features: bool,
    lib: bool,
    /// Firmware targets, each checked on its own with core and alloc built
    /// from source; the host without any.
    targets: Vec<&'static str>,
    rustflags: Option<&'static str>,
}

impl Check {
    fn new(kind: Kind, packages: &[&str]) -> Self {
        Self {
            kind,
            packages: packages.iter().map(|s| (*s).to_owned()).collect(),
            features: Vec::new(),
            no_default_features: false,
            lib: false,
            targets: Vec::new(),
            rustflags: None,
        }
    }

    fn test(package: &str) -> Self {
        Self::new(Kind::Test, &[package])
    }

    fn clippy(package: &str) -> Self {
        Self::new(Kind::Clippy, &[package])
    }

    fn build(packages: &[&str]) -> Self {
        Self::new(Kind::Build, packages)
    }

    fn features(mut self, features: &[&'static str]) -> Self {
        self.features.extend(features);
        self
    }

    fn no_default_features(mut self) -> Self {
        self.no_default_features = true;
        self
    }

    fn lib(mut self) -> Self {
        self.lib = true;
        self
    }

    fn targets(mut self, targets: &[&'static str]) -> Self {
        self.targets.extend(targets);
        self
    }

    fn rustflags(mut self, flags: &'static str) -> Self {
        self.rustflags = Some(flags);
        self
    }

    pub fn commands(&self) -> Vec<Command> {
        let targets: Vec<Option<&str>> = if self.targets.is_empty() {
            vec![None]
        } else {
            self.targets.iter().copied().map(Some).collect()
        };
        targets
            .into_iter()
            .map(|target| {
                let mut command = Command::new("cargo");
                command.arg(match self.kind {
                    Kind::Build => "build",
                    Kind::Clippy => "clippy",
                    Kind::Test => "test",
                });
                for package in &self.packages {
                    command.args(["-p", package]);
                }
                if self.lib {
                    command.arg("--lib");
                }
                if self.no_default_features {
                    command.arg("--no-default-features");
                }
                if !self.features.is_empty() {
                    command.args(["--features", &self.features.join(",")]);
                }
                if let Some(target) = target {
                    command.args(["--target", target, "-Zbuild-std=core,alloc"]);
                }
                if let Some(flags) = self.rustflags {
                    command.env("RUSTFLAGS", flags);
                }
                command
            })
            .collect()
    }
}

/// Discover workspace members under `crates/platform-*` that expose a `host`
/// feature and a library target, sorted by package name.
fn discover_host_platforms(
    root: &Path,
    metadata: &serde_json::Value,
) -> Result<Vec<String>, String> {
    let members = metadata["workspace_members"]
        .as_array()
        .ok_or("cargo metadata is missing workspace members")?;
    let packages = metadata["packages"]
        .as_array()
        .ok_or("cargo metadata is missing packages")?;
    let crates_root = root
        .join("crates")
        .canonicalize()
        .unwrap_or_else(|_| root.join("crates"));

    let mut platforms = Vec::new();
    for package in packages {
        if !members.contains(&package["id"]) {
            continue;
        }
        let Some(manifest_path) = package["manifest_path"].as_str() else {
            continue;
        };
        let manifest_dir = Path::new(manifest_path)
            .parent()
            .map(|p| p.canonicalize().unwrap_or_else(|_| p.to_path_buf()));
        let is_platform_dir = manifest_dir.as_deref().is_some_and(|dir| {
            dir.strip_prefix(&crates_root).ok().is_some_and(|rel| {
                let mut comps = rel.components();
                match (comps.next(), comps.next()) {
                    (Some(std::path::Component::Normal(name)), None) => {
                        name.to_string_lossy().starts_with("platform-")
                    }
                    _ => false,
                }
            })
        });
        if !is_platform_dir {
            continue;
        }
        let has_host = package["features"]
            .as_object()
            .is_some_and(|features| features.contains_key("host"));
        let has_lib = package["targets"].as_array().is_some_and(|targets| {
            targets.iter().any(|target| {
                target["kind"]
                    .as_array()
                    .is_some_and(|kinds| kinds.iter().any(|kind| kind == "lib"))
            })
        });
        if has_host
            && has_lib
            && let Some(name) = package["name"].as_str()
        {
            platforms.push(name.to_owned());
        }
    }
    platforms.sort();
    Ok(platforms)
}

/// Every check CI runs, with host platform Clippy checks discovered from
/// `metadata`.
pub fn checks_for_workspace(
    root: &Path,
    metadata: &serde_json::Value,
) -> Result<Vec<Check>, String> {
    let mut checks = static_checks();
    // fbuild compiles host plans on demand. Lint all of them here so a
    // broken plan fails the PR rather than the nightly bundle build.
    for platform in discover_host_platforms(root, metadata)? {
        checks.push(
            Check::clippy(&platform)
                .no_default_features()
                .features(&["host"])
                .lib(),
        );
    }
    checks.extend(post_platform_checks());
    Ok(checks)
}

fn static_checks() -> Vec<Check> {
    vec![
        // fstart linked as a library by a foreign firmware (the AST2700
        // BootMCU, riscv32imc) and the ARMv5TE BMC cores: neither has
        // compare-and-swap, and the library build owns no lang items.
        Check::build(&[
            "fstart-core",
            "fstart-log",
            "fstart-timestamp",
            "fstart-crypto",
            "fstart-ffs",
            "fstart-fdt",
            "fstart-store",
            "fstart-load",
            "fstart-stage",
        ])
        .no_default_features()
        .features(&[
            "fstart-stage/ffs",
            "fstart-stage/ffs-signature",
            "fstart-stage/fdt",
            "fstart-stage/handoff",
            "fstart-stage/alloc",
        ])
        .targets(&["riscv32imc-unknown-none-elf", "armv5te-none-eabi"])
        .rustflags("--cfg portable_atomic_unsafe_assume_single_core"),
        Check::test("fstart-stage").lib().features(&[
            "ffs",
            "ffs-signature",
            "fdt",
            "fit",
            "x86_64",
        ]),
        Check::test("fstart-boot").lib().features(&["crabefi-ui"]),
        Check::test("fstart-driver-intel").lib(),
        Check::test("fstart-platform-intel")
            .lib()
            .features(&["host"]),
        // Without the default consoles, and with the debug ones.
        Check::test("fstart-log").no_default_features(),
        Check::test("fstart-log").features(&["debug-consoles"]),
        Check::test("fstart-log").features(&["memconsole"]),
        Check::test("fstart-log").features(&["memconsole", "debug-consoles"]),
        Check::test("fstart-acpi").features(&["x86", "flog"]),
    ]
}

fn post_platform_checks() -> Vec<Check> {
    let mut checks = Vec::new();
    // Coreboot and bare ELF payloads call the stage's public measured loader,
    // also without a TPM.
    for payload in [&["coreboot"][..], &["coreboot", "tcg"], &["elf"]] {
        checks.push(
            Check::clippy("fstart-payload")
                .lib()
                .features(payload)
                .features(&["fstart-stage/x86_64"]),
        );
    }
    // crabios is x86 only, whatever the host. No board links it with a TPM
    // and the ACPI log together.
    checks.push(
        Check::clippy("fstart-payload")
            .lib()
            .features(&["crabios", "tcg", "acpi-log", "fstart-stage/x86_64"])
            .targets(&["x86_64-unknown-none"]),
    );
    // The AMD drivers and the AMD stage as firmware links them: every IP
    // block and every SoC; a board links what its SoCs reach.
    checks.push(Check::clippy("fstart-driver-amd").targets(&["x86_64-unknown-none"]));
    checks.push(
        Check::clippy("fstart-platform-amd")
            .features(&["bundle"])
            .targets(&["x86_64-unknown-none"]),
    );
    checks
}

const AMD_DRIVER_MANIFEST: &str = "crates/driver-amd/Cargo.toml";

fn workspace_metadata(root: &Path) -> Result<serde_json::Value, String> {
    let output = Command::new("cargo")
        .args([
            "metadata",
            "--no-deps",
            "--format-version=1",
            "--manifest-path",
            "Cargo.toml",
        ])
        .current_dir(root)
        .output()
        .map_err(|e| format!("could not run cargo metadata: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    serde_json::from_slice(&output.stdout).map_err(|e| format!("invalid cargo metadata: {e}"))
}

fn check_driver_amd_features_from_metadata(metadata: &serde_json::Value) -> Result<(), String> {
    // `default` is Cargo's selector for a set of features, not a capability.
    const APPROVED: &[&str] = &["acpi", "default", "smbios", "smm", "spi-flash", "testing"];

    // Cargo reports the effective feature names, including implicit features
    // for optional dependencies unless hidden with `dep:`. It need not
    // resolve or build any dependencies to do this.
    let members = metadata["workspace_members"]
        .as_array()
        .ok_or("cargo metadata is missing workspace members")?;
    let packages = metadata["packages"]
        .as_array()
        .ok_or("cargo metadata is missing packages")?;
    let driver = packages
        .iter()
        .find(|p| p["name"] == "fstart-driver-amd" && members.contains(&p["id"]))
        .ok_or_else(|| {
            format!("{AMD_DRIVER_MANIFEST}: fstart-driver-amd is not a workspace member")
        })?;
    let features = driver["features"].as_object().ok_or_else(|| {
        format!("{AMD_DRIVER_MANIFEST}: cargo metadata is missing driver features")
    })?;
    let mut unapproved: Vec<_> = features
        .keys()
        .map(String::as_str)
        .filter(|name| !APPROVED.contains(name))
        .collect();
    if unapproved.is_empty() {
        return Ok(());
    }
    unapproved.sort_unstable();
    Err(format!(
        "{AMD_DRIVER_MANIFEST}: unapproved Cargo features: {}. \
         Keep shared capabilities in driver-amd, select SoCs and IP versions in \
         crates/platform-amd, and put board policy in boards/.",
        unapproved.join(", ")
    ))
}

#[cfg(test)]
fn check_driver_amd_features(root: &Path) -> Result<(), String> {
    check_driver_amd_features_from_metadata(&workspace_metadata(root)?)
}

/// Every Cargo workspace member must inherit `[workspace.lints]` via
/// `[lints] workspace = true`.
fn check_workspace_lints_from_metadata(
    root: &Path,
    metadata: &serde_json::Value,
) -> Result<(), String> {
    let members = metadata["workspace_members"]
        .as_array()
        .ok_or("cargo metadata is missing workspace members")?;
    let packages = metadata["packages"]
        .as_array()
        .ok_or("cargo metadata is missing packages")?;

    let mut checked = 0usize;
    let mut missing = Vec::new();
    for package in packages {
        if !members.contains(&package["id"]) {
            continue;
        }
        let manifest_path = package["manifest_path"]
            .as_str()
            .ok_or("cargo metadata package is missing manifest_path")?;
        checked += 1;
        let cargo_toml = Path::new(manifest_path);
        let text = std::fs::read_to_string(cargo_toml)
            .map_err(|e| format!("failed to read {}: {e}", cargo_toml.display()))?;
        let parsed: toml::Table = toml::from_str(&text)
            .map_err(|e| format!("failed to parse {}: {e}", cargo_toml.display()))?;
        let inherits = parsed
            .get("lints")
            .and_then(|l| l.get("workspace"))
            .and_then(|w| w.as_bool())
            == Some(true);
        if !inherits {
            let rel = cargo_toml
                .strip_prefix(root)
                .unwrap_or(cargo_toml)
                .to_string_lossy()
                .replace('\\', "/");
            missing.push(rel);
        }
    }
    if checked == 0 {
        return Err("cargo metadata reported zero workspace members".to_owned());
    }
    if missing.is_empty() {
        return Ok(());
    }
    missing.sort();
    Err(format!(
        "missing `[lints] workspace = true` in: {}",
        missing.join(", ")
    ))
}

#[cfg(test)]
fn check_workspace_lints(root: &Path) -> Result<(), String> {
    check_workspace_lints_from_metadata(root, &workspace_metadata(root)?)
}

/// Every `crates/*` workspace member must have an entry in the root
/// `Cargo.toml`'s `[workspace.dependencies]` table so downstream crates and
/// boards can reference it with `workspace = true`.
fn check_workspace_dependencies_from_metadata(
    root: &Path,
    metadata: &serde_json::Value,
) -> Result<(), String> {
    let root_toml_path = root.join("Cargo.toml");
    let text = std::fs::read_to_string(&root_toml_path)
        .map_err(|e| format!("failed to read {}: {e}", root_toml_path.display()))?;
    let parsed: toml::Table = toml::from_str(&text)
        .map_err(|e| format!("failed to parse {}: {e}", root_toml_path.display()))?;
    let ws_deps = parsed
        .get("workspace")
        .and_then(|w| w.get("dependencies"))
        .and_then(|d| d.as_table())
        .ok_or("root Cargo.toml is missing [workspace.dependencies]")?;

    let ws_root = metadata["workspace_root"]
        .as_str()
        .ok_or("cargo metadata is missing workspace_root")?;
    let members = metadata["workspace_members"]
        .as_array()
        .ok_or("cargo metadata is missing workspace members")?;
    let packages = metadata["packages"]
        .as_array()
        .ok_or("cargo metadata is missing packages")?;

    let crates_dir = Path::new(ws_root).join("crates");
    let mut checked = 0usize;
    let mut missing = Vec::new();
    for package in packages {
        if !members.contains(&package["id"]) {
            continue;
        }
        let manifest_path = package["manifest_path"]
            .as_str()
            .ok_or("cargo metadata package is missing manifest_path")?;
        if !Path::new(manifest_path).starts_with(&crates_dir) {
            continue;
        }
        let name = package["name"]
            .as_str()
            .ok_or("cargo metadata package is missing name")?;
        checked += 1;
        if !ws_deps.contains_key(name) {
            missing.push(name.to_owned());
        }
    }
    if checked == 0 {
        return Err("cargo metadata reported zero crates/* workspace members".to_owned());
    }
    if missing.is_empty() {
        return Ok(());
    }
    missing.sort();
    Err(format!(
        "missing from root [workspace.dependencies]: {}",
        missing.join(", ")
    ))
}

#[cfg(test)]
fn check_workspace_dependencies(root: &Path) -> Result<(), String> {
    check_workspace_dependencies_from_metadata(root, &workspace_metadata(root)?)
}

/// Permitted binary filenames under `boards/*/*/src/bin/`.
///
/// Any new per-board binary kind must be added here intentionally; update
/// slot selection belongs in the platform, not in a per-board `ro.rs`.
const ALLOWED_BOARD_BINS: &[&str] = &[
    "bootblock.rs",
    "genoa.rs",
    "main.rs",
    "postcar.rs",
    "ramstage.rs",
    "stage.rs",
    "turin.rs",
];

/// Tokens that indicate update-selector code leaking into `boards/`.
///
/// Board-level policy constants and PCIe slot names are allowed; only
/// slot-selector symbols and macros are forbidden.
const FORBIDDEN_BOARD_TOKENS: &[&str] = &["ro_bin!", "::ab::", "q35_ab", "ab_ro", "slot::ro"];

/// Whether `line` names `token` as whole snake_case words: `slot::ro`
/// matches `slot::ro::run` but not `slot::rom`; `ab_ro` matches
/// `ab_ro_policy` and `run_q35_ab_ro` but not `tab_row`.
fn names_token(line: &str, token: &str) -> bool {
    let word = |c: char| c.is_alphanumeric();
    line.match_indices(token).any(|(start, _)| {
        let before = line[..start].chars().next_back();
        let after = line[start + token.len()..].chars().next();
        let open = token.starts_with(word) && before.is_some_and(word);
        let close = token.ends_with(word) && after.is_some_and(word);
        !open && !close
    })
}

fn rel_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn sorted_dir_entries(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut entries = std::fs::read_dir(dir)
        .map_err(|e| format!("failed to read {}: {e}", dir.display()))?
        .map(|entry| {
            entry
                .map(|e| e.path())
                .map_err(|e| format!("failed to read entry in {}: {e}", dir.display()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    entries.sort();
    Ok(entries)
}

/// Boards carry no update-selector binary (`src/bin/ro.rs`), only explicitly
/// allowed per-board binary filenames, and no board source may name the slot
/// selector.
fn check_board_update_selector(root: &Path) -> Result<(), String> {
    let boards_dir = root.join("boards");
    if !boards_dir.is_dir() {
        return Err("boards/: directory not found".to_owned());
    }

    let mut stack = vec![boards_dir];
    let mut violations = Vec::new();
    let mut bin_dirs_checked = 0usize;
    let mut rs_files_checked = 0usize;

    while let Some(dir) = stack.pop() {
        let is_src_bin = dir.file_name() == Some(OsStr::new("bin"))
            && dir.parent().and_then(Path::file_name) == Some(OsStr::new("src"));
        let entries = sorted_dir_entries(&dir)?;
        if is_src_bin {
            bin_dirs_checked += 1;
            for entry in &entries {
                let rel = rel_path(root, entry);
                let name = entry
                    .file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default();
                if name == "ro.rs" || name == "ro" {
                    violations.push(format!(
                        "{rel}: boards carry no update-selector binary; slot selection lives in the platform"
                    ));
                } else if !entry.is_file() || !ALLOWED_BOARD_BINS.contains(&name.as_ref()) {
                    violations.push(format!(
                        "{rel}: unapproved board binary `{name}`; allowed names are {}",
                        ALLOWED_BOARD_BINS.join(", ")
                    ));
                }
            }
        }

        let mut subdirs = Vec::new();
        for entry in entries {
            if entry.is_dir() {
                if entry.file_name() != Some(OsStr::new("target")) {
                    subdirs.push(entry);
                }
                continue;
            }
            if entry.extension() != Some(OsStr::new("rs")) {
                continue;
            }
            rs_files_checked += 1;
            let text = std::fs::read_to_string(&entry)
                .map_err(|e| format!("failed to read {}: {e}", entry.display()))?;
            let rel = rel_path(root, &entry);
            for (idx, line) in text.lines().enumerate() {
                for &token in FORBIDDEN_BOARD_TOKENS {
                    if names_token(line, token) {
                        violations.push(format!(
                            "{rel}:{}: board source names forbidden token `{token}`; slot selection lives in the platform",
                            idx + 1
                        ));
                    }
                }
            }
        }
        stack.extend(subdirs.into_iter().rev());
    }

    if bin_dirs_checked == 0 || rs_files_checked == 0 {
        return Err("boards/: found no board binaries or Rust sources".to_owned());
    }
    if violations.is_empty() {
        return Ok(());
    }
    Err(violations.join("\n"))
}

/// The only sources that may suppress the MMIO rule in `clippy.toml`
/// (`disallowed_methods` / `disallowed_types`): the barrier-aware accessors
/// themselves, and memory that is not MMIO.
const RAW_VOLATILE_SOURCES: &[&str] = &[
    "crates/arch/src/x86/boot/car_teardown.rs",
    "crates/core/src/ffs/trust.rs",
    "crates/core/src/mmio.rs",
    "crates/core/src/services/boot_media.rs",
    "crates/memtest/src/lib.rs",
];

/// Hardware access goes through `fstart_core::mmio`: no source outside
/// [`RAW_VOLATILE_SOURCES`] may name the lints that enforce it.
fn check_mmio_suppressions(root: &Path) -> Result<(), String> {
    let mut stack: Vec<PathBuf> = ["crates", "boards"]
        .iter()
        .map(|dir| root.join(dir))
        .collect();
    let mut violations = Vec::new();
    while let Some(dir) = stack.pop() {
        for entry in sorted_dir_entries(&dir)? {
            if entry.is_dir() {
                if entry.file_name() != Some(OsStr::new("target")) {
                    stack.push(entry);
                }
                continue;
            }
            if entry.extension() != Some(OsStr::new("rs")) {
                continue;
            }
            let rel = rel_path(root, &entry);
            if RAW_VOLATILE_SOURCES.contains(&rel.as_str()) {
                continue;
            }
            let text = std::fs::read_to_string(&entry)
                .map_err(|e| format!("failed to read {}: {e}", entry.display()))?;
            for (idx, line) in text.lines().enumerate() {
                if line.contains("clippy::disallowed_methods")
                    || line.contains("clippy::disallowed_types")
                {
                    violations.push(format!(
                        "{rel}:{}: suppresses the MMIO rule; use fstart_core::mmio, or add the file to RAW_VOLATILE_SOURCES if it is not MMIO",
                        idx + 1
                    ));
                }
            }
        }
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations.join("\n"))
    }
}

/// `fstart-driver-*` crates must never depend on `fstart-platform-*` crates
/// (across normal, dev, and build dependencies).
fn check_driver_layer_deps_from_metadata(metadata: &serde_json::Value) -> Result<(), String> {
    let members = metadata["workspace_members"]
        .as_array()
        .ok_or("cargo metadata is missing workspace members")?;
    let packages = metadata["packages"]
        .as_array()
        .ok_or("cargo metadata is missing packages")?;
    let mut violations = Vec::new();
    for pkg in packages {
        if !members.contains(&pkg["id"]) {
            continue;
        }
        let Some(name) = pkg["name"].as_str() else {
            continue;
        };
        if !name.starts_with("fstart-driver-") {
            continue;
        }
        let deps = pkg["dependencies"]
            .as_array()
            .ok_or("cargo metadata package is missing dependencies")?;
        for dep in deps {
            if let Some(dep_name) = dep["name"].as_str()
                && dep_name.starts_with("fstart-platform-")
            {
                violations.push(format!(
                    "{name} depends on {dep_name}; drivers must not depend on platform crates"
                ));
            }
        }
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations.join("\n"))
    }
}

fn is_ab_feature(name: &str) -> bool {
    name.split('-').any(|segment| segment == "ab")
}

/// No workspace `Cargo.toml` may define an A/B Cargo feature (`ab`, `ab-*`,
/// `*-ab`, or `*-ab-*`).
fn check_no_ab_cargo_features_from_metadata(
    root: &Path,
    metadata: &serde_json::Value,
) -> Result<(), String> {
    let ws_root = metadata["workspace_root"]
        .as_str()
        .map(Path::new)
        .unwrap_or(root);
    let members = metadata["workspace_members"]
        .as_array()
        .ok_or("cargo metadata is missing workspace members")?;
    let packages = metadata["packages"]
        .as_array()
        .ok_or("cargo metadata is missing packages")?;

    let mut checked = 0usize;
    let mut hits: Vec<(String, String)> = Vec::new();
    for package in packages {
        if !members.contains(&package["id"]) {
            continue;
        }
        let manifest_path = package["manifest_path"]
            .as_str()
            .ok_or("cargo metadata package is missing manifest_path")?;
        let features = package["features"]
            .as_object()
            .ok_or("cargo metadata package is missing features")?;
        checked += 1;
        let rel = rel_path(ws_root, Path::new(manifest_path));
        for feature in features.keys() {
            if is_ab_feature(feature) {
                hits.push((rel.clone(), feature.clone()));
            }
        }
    }
    if checked == 0 {
        return Err("cargo metadata reported zero workspace members".to_owned());
    }
    if hits.is_empty() {
        return Ok(());
    }
    hits.sort();
    let violations: Vec<String> = hits
        .into_iter()
        .map(|(rel, feature)| {
            format!(
                "{rel}: forbidden A/B Cargo feature `{feature}`; A/B layout is selected by the build plan, not Cargo features"
            )
        })
        .collect();
    Err(violations.join("\n"))
}

#[cfg(test)]
fn check_no_ab_cargo_features(root: &Path) -> Result<(), String> {
    check_no_ab_cargo_features_from_metadata(root, &workspace_metadata(root)?)
}

/// Why an x86-64 board does not have `--option layout=ro-a-b`.
#[derive(Clone, Copy, Debug)]
enum NoSlots {
    /// Its flash, of at most 1 MiB, has no room for three copies of the firmware.
    SmallFlash,
    /// Its chipset does not use the shared flow yet: `docs/firmware-updates.md`
    /// says what it has to supply.
    Chipset,
}

/// The x86-64 boards without RO/A/B. **This list may only get shorter.** A new
/// x86-64 board with enough flash has the layout from the start, and an entry
/// that has become wrong fails the check.
const WITHOUT_SLOTS: &[(&str, NoSlots)] = &[
    ("asus-p5gc-mx", NoSlots::SmallFlash),
    ("gigabyte-ga-945gcm-s2l", NoSlots::SmallFlash),
    ("gigabyte-ga-d510ud", NoSlots::SmallFlash),
    ("intel-d510mo", NoSlots::SmallFlash),
    ("intel-d945gclf", NoSlots::SmallFlash),
    ("foxconn-d41s", NoSlots::Chipset),
    ("framework-lotus", NoSlots::Chipset),
    ("gmktec-k11", NoSlots::Chipset),
    ("google-peppy", NoSlots::Chipset),
    ("lenovo-m900-tiny", NoSlots::Chipset),
    ("lenovo-t400", NoSlots::Chipset),
    ("lenovo-t480", NoSlots::Chipset),
    ("lenovo-t61", NoSlots::Chipset),
    ("lenovo-x200", NoSlots::Chipset),
    ("lenovo-x201", NoSlots::Chipset),
    ("lenovo-x220", NoSlots::Chipset),
    ("lenovo-x61", NoSlots::Chipset),
];

/// Check that every x86-64 board resolves with every slot layout, apart from
/// [`WITHOUT_SLOTS`], and that a board offering the `layout` option compiles the
/// same units and stages for `plain`, `ro-a`, and `ro-a-b` (and across any
/// alternative `entry-mode`s its boot tests exercise). So the usual build of a
/// board also builds what its slots run.
fn check_layout_invariant_units(root: &Path) -> Result<(), String> {
    use fstart_image_build::plan::{BuildSelection, PlanError};
    use std::collections::BTreeMap;

    let boards = crate::board_manifest::discover(root)?;
    let mut by_platform: BTreeMap<String, Vec<crate::board_manifest::BoardManifest>> =
        BTreeMap::new();
    for board in boards {
        if let Some(profile) = &board.build_profile {
            by_platform
                .entry(profile.dependency.clone())
                .or_default()
                .push(board);
        }
    }

    let mut checked_boards = 0usize;
    let mut violations = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (_platform, platform_boards) in by_platform {
        for board in &platform_boards {
            let mut plain_sel = BuildSelection::default();
            plain_sel.set_option("layout", "plain");
            let plain = match crate::plan_executor::Resolved::try_load(root, board, plain_sel) {
                Ok(resolved) => resolved,
                // Only another architecture may be without the option.
                Err(PlanError::UnknownOption(_) | PlanError::UnsupportedOption(_)) => {
                    if board.arch.as_deref() == Some("x86_64") {
                        violations.push(format!("{}: takes no layout option", board.board));
                    }
                    continue;
                }
                Err(err) => {
                    violations.push(format!(
                        "{}: layout=plain failed to resolve: {err}",
                        board.board
                    ));
                    continue;
                }
            };
            checked_boards += 1;
            let without = (WITHOUT_SLOTS.iter())
                .find(|(name, _)| *name == board.board)
                .map(|(_, why)| *why);
            seen.extend(without.map(|_| board.board.clone()));
            if plain.plan.platform != fstart_core::Platform::X86_64 {
                continue;
            }
            // Collect entry modes exercised by this board's run recipe (plus default).
            let mut entry_modes: Vec<Option<String>> = vec![None];
            if let Some(run) = &plain.plan.run {
                for test in &run.tests {
                    if let Some(mode) = test.options.get("entry-mode")
                        && !entry_modes
                            .iter()
                            .any(|m| m.as_deref() == Some(mode.as_str()))
                    {
                        entry_modes.push(Some(mode.clone()));
                    }
                }
            }
            for mode in entry_modes {
                let mut baseline_units: Option<serde_json::Value> = None;
                let mut baseline_stages: Option<Vec<String>> = None;
                for layout in ["plain", "ro-a", "ro-a-b"] {
                    let mut sel = BuildSelection::default();
                    sel.set_option("layout", layout);
                    if let Some(mode) = &mode {
                        sel.set_option("entry-mode", mode.clone());
                    }
                    let resolved = match crate::plan_executor::Resolved::try_load(root, board, sel)
                    {
                        Ok(_) if layout == "ro-a-b" && without.is_some() => {
                            violations.push(format!(
                                "{}: has layout=ro-a-b now, remove it from WITHOUT_SLOTS",
                                board.board
                            ));
                            continue;
                        }
                        Ok(resolved) => resolved,
                        Err(_) if layout != "plain" && without.is_some() => continue,
                        Err(err) => {
                            violations.push(format!(
                                "{}: layout={layout} mode={:?} failed to resolve: {err}",
                                board.board, mode
                            ));
                            continue;
                        }
                    };
                    let units = serde_json::to_value(&resolved.plan.units)
                        .map_err(|e| format!("{}: serialize units: {e}", board.board))?;
                    if let Some(expected) = &baseline_units {
                        if &units != expected
                            || baseline_stages.as_ref() != Some(&resolved.plan.stages)
                        {
                            violations.push(format!(
                                "{}: layout={layout} (mode={:?}) changed compilation units relative to layout=plain",
                                board.board, mode
                            ));
                        }
                    } else {
                        baseline_units = Some(units);
                        baseline_stages = Some(resolved.plan.stages.clone());
                    }
                }
            }
        }
    }

    for (name, why) in WITHOUT_SLOTS {
        if !seen.contains(*name) {
            violations.push(format!("{name}: no such board in WITHOUT_SLOTS ({why:?})"));
        }
    }
    if checked_boards == 0 {
        return Err("no board in workspace offered the layout option".to_owned());
    }
    if violations.is_empty() {
        return Ok(());
    }
    Err(violations.join("\n"))
}

/// `fbuild checks`: run (or list) every check; one failing never stops
/// the others.
pub fn run(list: bool) -> Result<(), String> {
    enum Step {
        DriverAmdFeatures,
        DriverLayerDeps,
        WorkspaceLints,
        WorkspaceDependencies,
        BoardUpdateSelector,
        MmioSuppressions,
        NoAbCargoFeatures,
        LayoutInvariantUnits,
        Cargo(Command),
    }

    let root = crate::build_board::workspace_root()?;
    let github = std::env::var_os("GITHUB_ACTIONS").is_some();
    let metadata = workspace_metadata(&root);
    let discovered = metadata
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|meta| checks_for_workspace(&root, meta));
    let mut failed = 0;
    let mut total = 0;
    let cargo_checks = match discovered {
        Ok(checks) => checks,
        // A listing must be complete.
        Err(error) if list => return Err(error),
        // Still run every check that needs no discovery.
        Err(error) => {
            total += 1;
            failed += 1;
            println!("FAIL Discover host platform checks: {error}");
            static_checks()
                .into_iter()
                .chain(post_platform_checks())
                .collect()
        }
    };
    let cargo_checks = cargo_checks
        .into_iter()
        .flat_map(|check| check.commands())
        .map(Step::Cargo);
    let policy_steps = [
        Step::DriverAmdFeatures,
        Step::DriverLayerDeps,
        Step::WorkspaceLints,
        Step::WorkspaceDependencies,
        Step::BoardUpdateSelector,
        Step::MmioSuppressions,
        Step::NoAbCargoFeatures,
        Step::LayoutInvariantUnits,
    ];
    for step in policy_steps.into_iter().chain(cargo_checks) {
        total += 1;
        let shown = match &step {
            Step::DriverAmdFeatures => "Check driver-amd capability features".to_owned(),
            Step::DriverLayerDeps => {
                "Check driver crates do not depend on platform crates".to_owned()
            }
            Step::WorkspaceLints => "Check workspace lint inheritance".to_owned(),
            Step::WorkspaceDependencies => "Check workspace dependency entries".to_owned(),
            Step::BoardUpdateSelector => "Check boards carry no update-selector code".to_owned(),
            Step::MmioSuppressions => "Check only MMIO accessors suppress the MMIO rule".to_owned(),
            Step::NoAbCargoFeatures => "Check workspace has no A/B Cargo features".to_owned(),
            Step::LayoutInvariantUnits => {
                "Check layout=ro-a-b resolves to the units of plain for every x86-64 board not in WITHOUT_SLOTS".to_owned()
            }
            Step::Cargo(command) => show(command),
        };
        if list {
            match step {
                Step::Cargo(_) => println!("{shown}"),
                _ => println!("# {shown}"),
            }
            continue;
        }
        if github {
            println!("::group::{shown}");
        } else {
            println!("+ {shown}");
        }
        let result = match step {
            Step::DriverAmdFeatures => metadata
                .as_ref()
                .map_err(Clone::clone)
                .and_then(check_driver_amd_features_from_metadata),
            Step::DriverLayerDeps => metadata
                .as_ref()
                .map_err(Clone::clone)
                .and_then(check_driver_layer_deps_from_metadata),
            Step::WorkspaceLints => metadata
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|meta| check_workspace_lints_from_metadata(&root, meta)),
            Step::WorkspaceDependencies => metadata
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|meta| check_workspace_dependencies_from_metadata(&root, meta)),
            Step::BoardUpdateSelector => check_board_update_selector(&root),
            Step::MmioSuppressions => check_mmio_suppressions(&root),
            Step::NoAbCargoFeatures => metadata
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|meta| check_no_ab_cargo_features_from_metadata(&root, meta)),
            Step::LayoutInvariantUnits => check_layout_invariant_units(&root),
            Step::Cargo(mut command) => command
                .current_dir(&root)
                .status()
                .map_err(|e| e.to_string())
                .and_then(|status| {
                    if status.success() {
                        Ok(())
                    } else {
                        Err(status.to_string())
                    }
                }),
        };
        if github {
            println!("::endgroup::");
        }
        if let Err(error) = result {
            if error.contains('\n') {
                println!("FAIL {shown}:\n{error}");
            } else {
                println!("FAIL {shown}: {error}");
            }
            if github {
                println!("::error title=fbuild checks::{shown}");
            }
            failed += 1;
        }
    }
    if list {
        return Ok(());
    }
    println!("\n{} of {total} checks passed", total - failed);
    match failed {
        0 => Ok(()),
        n => Err(format!("{n} check(s) failed")),
    }
}

fn show(command: &Command) -> String {
    let env = command
        .get_envs()
        .filter_map(|(k, v)| Some(format!("{}='{}' ", k.to_str()?, v?.to_str()?)))
        .collect::<String>();
    let args = command
        .get_args()
        .map(|arg| arg.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ");
    format!("{env}cargo {args}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(check: &Check) -> Vec<String> {
        check.commands().iter().map(show).collect()
    }

    #[test]
    fn a_check_is_one_cargo_command_per_target() {
        let check = Check::build(&["fstart-core", "fstart-log"])
            .no_default_features()
            .features(&["fstart-log/x"])
            .targets(&["riscv32imc-unknown-none-elf", "armv5te-none-eabi"])
            .rustflags("--cfg single_core");
        assert_eq!(
            shown(&check),
            [
                "RUSTFLAGS='--cfg single_core' cargo build -p fstart-core -p fstart-log \
                 --no-default-features --features fstart-log/x \
                 --target riscv32imc-unknown-none-elf -Zbuild-std=core,alloc",
                "RUSTFLAGS='--cfg single_core' cargo build -p fstart-core -p fstart-log \
                 --no-default-features --features fstart-log/x \
                 --target armv5te-none-eabi -Zbuild-std=core,alloc",
            ]
        );
        assert_eq!(shown(&Check::test("a").lib()), ["cargo test -p a --lib"]);
    }

    fn workspace_root() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    #[test]
    fn workspace_driver_amd_has_only_approved_features() {
        check_driver_amd_features(&workspace_root()).unwrap();
    }

    #[test]
    fn driver_amd_guard_checks_explicit_and_implicit_cargo_features() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("src")).unwrap();
        std::fs::write(tmp.path().join("src/lib.rs"), "").unwrap();
        std::fs::write(
            tmp.path().join("Cargo.toml"),
            r#"
[package]
name = "fstart-driver-amd"
version = "0.1.0"

[features]
default = ["acpi"]
acpi = ["dep:hidden", "forwarded/extra", "weak?/extra"]
zen6 = []

[dependencies]
hidden = { package = "private-thing", version = "1", optional = true }
forwarded = { package = "some-lib", version = "1", optional = true }
weak = { package = "another-lib", version = "1", optional = true }
required = "1"

[target.'cfg(target_os = "none")'.build-dependencies]
target-alias = { package = "build-tool", version = "1", optional = true }

[dev-dependencies]
testing-tool = "1"
"#,
        )
        .unwrap();

        let error = check_driver_amd_features(tmp.path()).unwrap_err();
        assert!(
            error.starts_with(
                "crates/driver-amd/Cargo.toml: unapproved Cargo features: forwarded, target-alias, weak, zen6."
            ),
            "{error}"
        );
        assert!(error.contains("crates/platform-amd") && error.contains("boards/"));
    }

    #[test]
    fn workspace_members_inherit_workspace_lints() {
        check_workspace_lints(&workspace_root()).unwrap();
    }

    #[test]
    fn workspace_crates_are_in_workspace_dependencies() {
        check_workspace_dependencies(&workspace_root()).unwrap();
    }

    #[test]
    fn workspace_boards_have_no_update_selector() {
        check_board_update_selector(&workspace_root()).unwrap();
    }

    #[test]
    fn workspace_has_no_ab_cargo_features() {
        check_no_ab_cargo_features(&workspace_root()).unwrap();
    }

    #[test]
    fn x86_64_boards_have_slots_of_the_same_units() {
        check_layout_invariant_units(&workspace_root()).unwrap();
    }

    #[test]
    fn workspace_dependencies_guard_rejects_missing_crate() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("Cargo.toml"),
            r#"
[workspace]
resolver = "3"
members = ["crates/*"]

[workspace.dependencies]
listed = { path = "crates/listed" }
"#,
        )
        .unwrap();
        for (dir, name) in [("crates/listed", "listed"), ("crates/unlisted", "unlisted")] {
            let src = tmp.path().join(dir).join("src");
            std::fs::create_dir_all(&src).unwrap();
            std::fs::write(src.join("lib.rs"), "").unwrap();
            std::fs::write(
                tmp.path().join(dir).join("Cargo.toml"),
                format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
            )
            .unwrap();
        }
        let err = check_workspace_dependencies(tmp.path()).unwrap_err();
        assert!(err.contains("unlisted"), "{err}");
        assert!(!err.contains("listed,"), "{err}");
    }

    #[test]
    fn workspace_lints_guard_uses_cargo_membership_and_rejects_missing_inheritance() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("Cargo.toml"),
            r#"
[workspace]
resolver = "3"
members = ["crates/ok", "extra/missing", "boards/vendor/local-override"]
exclude = ["crates/excluded"]

[workspace.lints.rust]
unused_must_use = "deny"
"#,
        )
        .unwrap();
        for (dir, manifest) in [
            (
                "crates/ok",
                "[package]\nname = \"ok\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[lints]\nworkspace = true\n",
            ),
            (
                "extra/missing",
                "[package]\nname = \"missing\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
            ),
            (
                "boards/vendor/local-override",
                "[package]\nname = \"local-override\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[lints.rust]\nunused_must_use = \"warn\"\n",
            ),
            (
                "crates/excluded",
                "[package]\nname = \"excluded\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
            ),
        ] {
            let src = tmp.path().join(dir).join("src");
            std::fs::create_dir_all(&src).unwrap();
            std::fs::write(src.join("lib.rs"), "").unwrap();
            std::fs::write(tmp.path().join(dir).join("Cargo.toml"), manifest).unwrap();
        }
        let err = check_workspace_lints(tmp.path()).unwrap_err();
        assert!(err.contains("extra/missing/Cargo.toml"), "{err}");
        assert!(
            err.contains("boards/vendor/local-override/Cargo.toml"),
            "{err}"
        );
        assert!(!err.contains("crates/ok/Cargo.toml"), "{err}");
        assert!(!err.contains("crates/excluded/Cargo.toml"), "{err}");
    }

    #[test]
    fn every_check_names_a_workspace_package() {
        let root = workspace_root();
        let metadata = workspace_metadata(&root).unwrap();
        let members: Vec<_> = metadata["packages"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|package| package["name"].as_str())
            .collect();
        let checks = checks_for_workspace(&root, &metadata).unwrap();
        for check in &checks {
            for package in &check.packages {
                assert!(
                    members.contains(&package.as_str()),
                    "{package} is no workspace member"
                );
            }
        }
    }

    #[test]
    fn discovers_sorted_host_platform_members_only() {
        let root = Path::new("/ws");
        let metadata = serde_json::json!({
            "workspace_members": ["p-z", "p-a", "p-nohost", "core"],
            "packages": [
                {
                    "id": "p-z",
                    "name": "fstart-platform-z",
                    "manifest_path": "/ws/crates/platform-z/Cargo.toml",
                    "features": {"host": []},
                    "targets": [{"kind": ["lib"]}]
                },
                {
                    "id": "p-a",
                    "name": "fstart-platform-a",
                    "manifest_path": "/ws/crates/platform-a/Cargo.toml",
                    "features": {"host": []},
                    "targets": [{"kind": ["lib"]}]
                },
                {
                    "id": "p-nohost",
                    "name": "fstart-platform-nohost",
                    "manifest_path": "/ws/crates/platform-nohost/Cargo.toml",
                    "features": {},
                    "targets": [{"kind": ["lib"]}]
                },
                {
                    "id": "p-excluded",
                    "name": "fstart-platform-excluded",
                    "manifest_path": "/ws/crates/platform-excluded/Cargo.toml",
                    "features": {"host": []},
                    "targets": [{"kind": ["lib"]}]
                },
                {
                    "id": "core",
                    "name": "fstart-core",
                    "manifest_path": "/ws/crates/core/Cargo.toml",
                    "features": {"host": []},
                    "targets": [{"kind": ["lib"]}]
                }
            ]
        });
        assert_eq!(
            discover_host_platforms(root, &metadata).unwrap(),
            vec!["fstart-platform-a", "fstart-platform-z"]
        );
    }
}
