use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// A board variant declared under `[package.metadata.fstart.variants.<id>]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variant {
    pub features: Vec<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardManifest {
    /// Requested board id: the base board id, or the variant id when a
    /// variant was selected.
    pub board: String,
    pub package: String,
    pub dir: PathBuf,
    /// Board directory relative to `boards/`, e.g. `lenovo/x61`.
    pub rel_dir: PathBuf,
    /// Discovery index only: the board's ISA (`fstart_core::Platform`
    /// spelling), used to group boards without resolving their plans
    /// (CI shards). The resolved plan states the authoritative arch and
    /// target; fbuild checks this against it, never builds from it.
    pub arch: Option<String>,
    /// Cargo features contributed by the selected variant, merged into unit
    /// feature sets by the plan executor.
    pub variant_features: Vec<String>,
    /// Declared variants, keyed by variant id in lexical order.
    pub variants: BTreeMap<String, Variant>,
    pub build_profile: Option<ProfileRef>,
    /// Human-readable name, e.g. "ThinkPad X60"; the selected variant's when
    /// it has one.
    pub name: Option<String>,
    /// The vendor download that works as this board's donor image.
    pub donor: Option<crate::bundle::DonorSource>,
}

/// Direct Cargo dependency exposing the `HostPlan` host contract.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileRef {
    pub dependency: String,
}

// Only fstart's tables are closed. Cargo and other tools own the rest of the
// manifest, so their keys must remain unrestricted here.
#[derive(Deserialize)]
struct CargoManifest {
    package: Package,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    metadata: PackageMetadata,
}

#[derive(Deserialize)]
struct PackageMetadata {
    fstart: BoardMetadata,
}

/// Discovery and opt-in resolved build metadata.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct BoardMetadata {
    board: String,
    arch: Option<String>,
    #[serde(default)]
    variants: BTreeMap<String, VariantMetadata>,
    build_profile: Option<ProfileRef>,
    /// The board's AMD firmware table, read by the AMD platform
    /// (`fstart_image_build::amd::blobs::BoardBlobs`), not by fbuild.
    #[serde(default)]
    #[expect(dead_code, reason = "the AMD platform reads this table, not fbuild")]
    amd: Option<toml::Value>,
    /// See [`BoardManifest::name`].
    name: Option<String>,
    /// See [`BoardManifest::donor`].
    donor: Option<crate::bundle::DonorSource>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct VariantMetadata {
    #[serde(default)]
    features: Vec<String>,
    name: Option<String>,
}

/// Boards live at `boards/<vendor>/<board>/Cargo.toml`.
///
/// Validate the whole identity namespace before resolving any selection, so a
/// duplicate can never be hidden by directory order or base-board precedence.
pub fn discover(workspace_root: &Path) -> Result<Vec<BoardManifest>, String> {
    let boards_dir = workspace_root.join("boards");
    let mut manifests = Vec::new();

    for vendor_entry in fs::read_dir(&boards_dir)
        .map_err(|e| format!("failed to read {}: {e}", boards_dir.display()))?
    {
        let vendor_entry = vendor_entry.map_err(|e| format!("failed to read vendor dir: {e}"))?;
        let vendor_dir = vendor_entry.path();
        if !vendor_dir.is_dir() {
            continue;
        }
        for entry in fs::read_dir(&vendor_dir)
            .map_err(|e| format!("failed to read {}: {e}", vendor_dir.display()))?
        {
            let entry = entry.map_err(|e| format!("failed to read board dir entry: {e}"))?;
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let manifest = dir.join("Cargo.toml");
            if manifest.exists() {
                manifests.push(manifest);
            }
        }
    }

    // Stable diagnostics even if several manifests are invalid.
    manifests.sort();
    let mut boards = manifests
        .iter()
        .map(|manifest| read(manifest))
        .collect::<Result<Vec<_>, _>>()?;
    validate_identities(&boards)?;
    boards.sort_by(|a, b| a.board.cmp(&b.board));
    Ok(boards)
}

fn validate_identities(boards: &[BoardManifest]) -> Result<(), String> {
    let mut owners = BTreeMap::new();
    for board in boards {
        for id in std::iter::once(&board.board).chain(board.variants.keys()) {
            if let Some(previous) = owners.insert(id, &board.dir) {
                return Err(format!(
                    "duplicate board/variant id '{id}' in {} and {}",
                    previous.join("Cargo.toml").display(),
                    board.dir.join("Cargo.toml").display(),
                ));
            }
        }
    }
    Ok(())
}

/// Resolve a board or variant id to its manifest.
///
/// A variant id resolves to its board's manifest with `board` set to the
/// variant id and the variant's cargo features merged in.
pub fn find(workspace_root: &Path, board_name: &str) -> Result<BoardManifest, String> {
    find_in(&discover(workspace_root)?, board_name)
}

/// [`find`] over an already-discovered inventory, for callers resolving
/// many boards in one process.
pub fn find_in(boards: &[BoardManifest], board_name: &str) -> Result<BoardManifest, String> {
    if let Some(board) = boards.iter().find(|b| b.board == board_name) {
        return Ok(board.clone());
    }

    for board in boards {
        if let Some((variant_id, variant)) = board.variants.get_key_value(board_name) {
            let mut resolved = board.clone();
            resolved.board = variant_id.clone();
            resolved.variant_features = variant.features.clone();
            if let Some(name) = &variant.name {
                resolved.name = Some(name.clone());
            }
            return Ok(resolved);
        }
    }

    Err(format!(
        "board '{board_name}' not found: no boards/<vendor>/<board>/Cargo.toml declares it as \
         package.metadata.fstart.board or as a package.metadata.fstart.variants entry"
    ))
}

fn read(manifest: &Path) -> Result<BoardManifest, String> {
    let text = fs::read_to_string(manifest)
        .map_err(|e| format!("failed to read {}: {e}", manifest.display()))?;
    parse(&text, manifest)
}

fn parse(text: &str, manifest: &Path) -> Result<BoardManifest, String> {
    let parsed: CargoManifest = toml::from_str(text)
        .map_err(|e| format!("invalid board manifest {}: {e}", manifest.display()))?;
    let metadata = parsed.package.metadata.fstart;
    for id in std::iter::once(&metadata.board).chain(metadata.variants.keys()) {
        // Identity becomes an artifact/workspace path component. Do not accept
        // path traversal, separators, whitespace or non-portable spellings.
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(format!(
                "invalid board/variant id '{id}' in {}: expected ASCII letters, digits, '-' or '_'",
                manifest.display(),
            ));
        }
    }
    let dir = manifest
        .parent()
        .ok_or_else(|| format!("manifest has no parent: {}", manifest.display()))?
        .to_path_buf();
    let rel_dir = rel_dir_under_boards(&dir);
    if let Some(donor) = &metadata.donor {
        donor
            .validate()
            .map_err(|e| format!("{}: donor: {e}", manifest.display()))?;
    }

    Ok(BoardManifest {
        board: metadata.board,
        package: parsed.package.name,
        dir,
        rel_dir,
        arch: metadata.arch,
        variant_features: Vec::new(),
        variants: metadata
            .variants
            .into_iter()
            .map(|(id, v)| {
                (
                    id,
                    Variant {
                        features: v.features,
                        name: v.name,
                    },
                )
            })
            .collect(),
        build_profile: metadata.build_profile,
        name: metadata.name,
        donor: metadata.donor,
    })
}

/// `<...>/boards/<vendor>/<board>` -> `<vendor>/<board>`; falls back to the
/// directory name when the manifest is not under a `boards/` root (tests).
fn rel_dir_under_boards(dir: &Path) -> PathBuf {
    let mut components: Vec<&std::ffi::OsStr> = Vec::new();
    for component in dir.iter().rev() {
        if component == "boards" {
            return components.iter().rev().collect();
        }
        components.push(component);
    }
    dir.file_name().map(PathBuf::from).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{Variant, discover, find, parse};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const MANIFEST: &str = r#"
        [package] # Cargo owns keys outside fstart metadata
        name = 'fstart-board-test'
        edition = '2024'
        [package.metadata.other-tool]
        anything = true
        [package.metadata.fstart] # inline comments are ordinary TOML
        board = 'test-board'
        arch = 'riscv64'
        [package.metadata.fstart.variants."test-variant"]
        features = [
            'variant-test', # comment
        ]
    "#;

    struct Inventory(PathBuf);

    impl Inventory {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            Self(std::env::temp_dir().join(format!(
                "fstart-discovery-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            )))
        }

        fn add(&self, dir: &str, text: &str) {
            let dir = self.0.join("boards").join(dir);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("Cargo.toml"), text).unwrap();
        }
    }

    impl Drop for Inventory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn parses_toml_without_leaking_cargo_or_variant_fields() {
        let board = parse(MANIFEST, Path::new("boards/vendor/test/Cargo.toml")).unwrap();
        assert_eq!(board.board, "test-board");
        assert_eq!(board.package, "fstart-board-test");
        assert_eq!(board.rel_dir, Path::new("vendor/test"));
        assert_eq!(board.arch.as_deref(), Some("riscv64"));
        assert_eq!(
            board.variants,
            BTreeMap::from([(
                "test-variant".into(),
                Variant {
                    features: vec!["variant-test".into()],
                    name: None,
                },
            )])
        );
    }

    #[test]
    fn rejects_invalid_metadata_with_manifest_context() {
        for (text, diagnostic) in [
            // A key the manifest format no longer has is rejected, not ignored.
            (
                MANIFEST.replace("arch = 'riscv64'", "arch = 'riscv64'\nschema = 1"),
                "unknown field `schema`",
            ),
            (
                MANIFEST.replace(
                    "arch = 'riscv64'",
                    "arch = 'riscv64'\nbuild-profile = { dependency = 'platform', name = 'rust' }",
                ),
                "unknown field `name`",
            ),
            (
                MANIFEST.replace("board = 'test-board'", ""),
                "missing field `board`",
            ),
            (
                MANIFEST.replace("board = 'test-board'", "baord = 'test-board'"),
                "unknown field",
            ),
            (
                MANIFEST.replace("features = [", "featuers = ["),
                "unknown field",
            ),
            (MANIFEST.replace("'variant-test',", "42,"), "invalid type"),
            (
                MANIFEST.replace("'variant-test',", "'variant-test'\n unexpected = true,"),
                "invalid",
            ),
            (
                MANIFEST.replace("board = 'test-board'", "board = '../escape'"),
                "invalid board/variant id",
            ),
            (
                MANIFEST.replace("test-variant", "../escape"),
                "invalid board/variant id",
            ),
            (
                MANIFEST.replace("board = 'test-board'", "board = ''"),
                "invalid board/variant id",
            ),
        ] {
            let error = parse(&text, Path::new("broken/Cargo.toml")).unwrap_err();
            assert!(error.contains("broken/Cargo.toml"), "{error}");
            assert!(error.contains(diagnostic), "expected {diagnostic}: {error}");
        }
        let error = parse(
            &format!("{MANIFEST}\nmisspelled = true"),
            Path::new("Cargo.toml"),
        )
        .unwrap_err();
        assert!(error.contains("unknown field `misspelled`"), "{error}");
    }

    #[test]
    fn discovers_excluded_boards_and_resolves_variants() {
        let inventory = Inventory::new();
        // Deliberately no workspace manifest or board compilation.
        inventory.add("vendor/test", MANIFEST);
        let base = find(&inventory.0, "test-board").unwrap();
        assert!(base.variant_features.is_empty());
        let variant = find(&inventory.0, "test-variant").unwrap();
        assert_eq!(variant.board, "test-variant");
        assert_eq!(variant.package, base.package);
        assert_eq!(variant.rel_dir, Path::new("vendor/test"));
        assert_eq!(variant.variant_features, ["variant-test"]);
        assert!(find(&inventory.0, "missing").is_err());
    }

    #[test]
    fn rejects_all_identity_collision_shapes() {
        for second in [
            // base/base
            MANIFEST.replace("test-variant", "other-variant"),
            // variant/variant
            MANIFEST.replace("test-board", "other-board"),
            // base/variant
            MANIFEST
                .replace("test-board", "test-variant")
                .replace("variants.\"test-variant\"", "variants.\"other-variant\""),
        ] {
            let inventory = Inventory::new();
            inventory.add("a/one", MANIFEST);
            inventory.add("z/two", &second);
            let error = find(&inventory.0, "test-board").unwrap_err();
            assert!(error.contains("duplicate board/variant id"), "{error}");
            assert!(error.contains("a/one/Cargo.toml"), "{error}");
            assert!(error.contains("z/two/Cargo.toml"), "{error}");
        }
        let inventory = Inventory::new();
        inventory.add(
            "vendor/test",
            &MANIFEST.replace("test-variant", "test-board"),
        );
        assert!(
            discover(&inventory.0)
                .unwrap_err()
                .contains("duplicate board/variant id")
        );
    }

    #[test]
    fn discovers_current_inventory_in_identity_order() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let boards = discover(&root).unwrap();
        assert!(!boards.is_empty());
        assert!(boards.windows(2).all(|pair| pair[0].board < pair[1].board));
        for board in &boards {
            assert_eq!(find(&root, &board.board).unwrap().package, board.package);
            for variant in board.variants.keys() {
                assert_eq!(find(&root, variant).unwrap().package, board.package);
            }
        }
    }

    #[test]
    fn boards_and_variants_carry_their_own_names() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let name = |id: &str| find(&root, id).unwrap().name;
        assert_eq!(name("lenovo-t60").as_deref(), Some("ThinkPad T60"));
        assert_eq!(name("lenovo-r60").as_deref(), Some("ThinkPad R60"));
        let donor = find(&root, "tyan-s8030").unwrap().donor.unwrap();
        assert!(donor.url.starts_with("https://"));
    }
}
