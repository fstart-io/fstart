//! The web assemblers of older bundle formats, next to the current one on
//! Pages. A page only opens bundles of its own format, so each older format
//! keeps the site of its newest release (`image-web.zip`) in `format-<N>/`.
//! That site lists releases through the GitHub API URL its `?api=` names;
//! `format-<N>/tags/<tag>/` answers that URL with the one release, so the
//! current page sends a release to `format-<N>/?api=tags/<tag>`.
//! `archives.json` maps each format to its directory. A release or format
//! that fails is left out: the page then reports it as unsupported.

use crate::{
    Result,
    nightly::{self, FORMAT_VERSION, Github, Release, write_json},
};
use serde::Deserialize;
use std::{
    cmp::Reverse,
    collections::BTreeMap,
    fs::{self, File},
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
struct Catalog {
    format_version: u32,
}

/// Write the sites of the formats other than [`FORMAT_VERSION`] that
/// `repo`'s published releases use into `out`, the current site.
pub(super) fn sites(repo: &str, proxy: &str, out: &Path, gh: &mut Github<'_>) -> Result<()> {
    if repo.split('/').count() != 2 || !repo.split('/').all(safe) {
        return Err("invalid repository".into());
    }
    let temp = tempfile::tempdir()?;
    let releases = nightly::releases(repo, gh)?;
    let mut formats = BTreeMap::<u32, Vec<&Release>>::new();
    for release in releases
        .iter()
        .filter(|r| !r.draft && has(r, "catalog.json") && has(r, "image-web.zip"))
    {
        // The proxy serves no other tag; the page reports it as it did.
        if !safe(&release.tag_name) {
            eprintln!("archive-sites: skipping release {:?}", release.tag_name);
            continue;
        }
        let catalog = download(repo, release, "catalog.json", temp.path(), gh)
            .and_then(|path| Ok(serde_json::from_slice::<Catalog>(&fs::read(path)?)?));
        let catalog = match catalog {
            Ok(catalog) => catalog,
            Err(error) => {
                eprintln!("archive-sites: skipping {}: {error}", release.tag_name);
                continue;
            }
        };
        if catalog.format_version != FORMAT_VERSION {
            formats
                .entry(catalog.format_version)
                .or_default()
                .push(release);
        }
    }
    let mut index = BTreeMap::new();
    for (format, mut releases) in formats {
        releases.sort_by_key(|r| Reverse(r.published_at));
        let directory = format!("format-{format}");
        let site = out.join(&directory);
        if let Err(error) = unpack(repo, releases[0], temp.path(), &site, gh) {
            eprintln!("archive-sites: no site for format {format}: {error}");
            let _ = fs::remove_dir_all(&site);
            continue;
        }
        write_json(
            &site.join("config.json"),
            &serde_json::json!({ "proxy": proxy, "repository": repo, "home": "../" }),
        )?;
        for release in releases {
            let listing = site
                .join("tags")
                .join(&release.tag_name)
                .join("repos")
                .join(repo)
                .join("releases");
            fs::create_dir_all(listing.parent().ok_or("listing has no parent")?)?;
            write_json(&listing, &[release])?;
        }
        index.insert(format.to_string(), format!("{directory}/"));
    }
    write_json(&out.join("archives.json"), &index)
}

fn unpack(
    repo: &str,
    release: &Release,
    temp: &Path,
    site: &Path,
    gh: &mut Github<'_>,
) -> Result<()> {
    let archive = download(repo, release, "image-web.zip", temp, gh)?;
    zip::ZipArchive::new(File::open(archive)?)?.extract(site)?;
    Ok(())
}

fn has(release: &Release, asset: &str) -> bool {
    release.assets.iter().any(|a| a.name == asset)
}

/// A name the site's paths and the release proxy accept (`client.mjs`).
fn safe(name: &str) -> bool {
    (1..=192).contains(&name.len())
        && !name.contains("..")
        && name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn download(
    repo: &str,
    release: &Release,
    asset: &str,
    temp: &Path,
    gh: &mut Github<'_>,
) -> Result<PathBuf> {
    let directory = temp.join(&release.tag_name);
    fs::create_dir_all(&directory)?;
    let directory_arg = directory.to_str().ok_or("invalid temporary path")?;
    gh(&[
        "release",
        "download",
        &release.tag_name,
        "--repo",
        repo,
        "--pattern",
        asset,
        "--dir",
        directory_arg,
        "--clobber",
    ])?;
    Ok(directory.join(asset))
}
