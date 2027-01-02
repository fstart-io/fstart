//! Assemble with the fbuild shipped alongside the selected bundles.
use crate::{Options, Result, runner::Case};
use fstart_image_build::{build_plan::BuildPlan, bundle::Bundle, synthetic::SyntheticFixture};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub struct Distribution<'a> {
    pub options: &'a Options,
    pub tmp: &'a Path,
}

impl<'a> Distribution<'a> {
    pub fn open(options: &'a Options, tmp: &'a Path) -> Result<Self> {
        if let Some(directory) = &options.distribution {
            run(Command::new("tar")
                .arg("-C")
                .arg(tmp)
                .arg("-xzf")
                .arg(directory.join("host-tools-linux-x86_64.tar.gz"))
                .arg("fbuild"))?;
        }
        Ok(Self { options, tmp })
    }
}

pub enum Input<'a> {
    SeaBios,
    Crabios,
    Uefi,
    Elf(&'a Path),
}

pub struct Image {
    pub path: PathBuf,
    pub plan: BuildPlan,
}

pub fn run(cmd: &mut Command) -> Result {
    let status = cmd.status().map_err(|e| format!("{cmd:?}: {e}"))?;
    if !status.success() {
        return Err(format!("{cmd:?}: {status}").into());
    }
    Ok(())
}

impl Case<'_> {
    pub fn compose(&self, board: &str, input: Input) -> Result<Image> {
        let payload = match input {
            Input::SeaBios => "coreboot",
            Input::Crabios => "crabios",
            Input::Elf(_) => "elf",
            Input::Uefi => "uefi-ui",
        };
        let bundle_path = self
            .dist
            .options
            .distribution
            .as_ref()
            .ok_or("bundle assembly requires --distribution")?
            .join(format!("{board}-{payload}.bundle.zip"));
        let bytes =
            fs::read(&bundle_path).map_err(|e| format!("{}: {e}", bundle_path.display()))?;
        let bundle = Bundle::decode(&bytes)?;
        if bundle.manifest.board != board || bundle.manifest.payload != payload {
            return Err(format!("{}: wrong board or payload", bundle_path.display()).into());
        }
        let out = self.work.join("image");
        let mut cmd = self.command(&self.dist.tmp.join("fbuild"))?;
        cmd.arg("compose-bundle")
            .arg("--bundle")
            .arg(&bundle_path)
            .arg("--out")
            .arg(&out);
        if bundle.manifest.packed_donor.is_some() {
            match bundle.synthesize_fixture()? {
                SyntheticFixture::Assembled(bytes) => {
                    if matches!(input, Input::Elf(_)) {
                        return Err(
                            "cannot supply an ELF input to a hash-pinned synthetic bundle".into(),
                        );
                    }
                    let path = self.work.join("synthetic.rom");
                    fs::write(&path, bytes)?;
                    return Ok(Image {
                        path,
                        plan: bundle.manifest.plan,
                    });
                }
                SyntheticFixture::Donor(donor) => {
                    let path = self.work.join("inert.rom");
                    fs::write(&path, donor)?;
                    cmd.arg("--donor").arg(path);
                }
            }
        }
        if let Input::Elf(elf) = input {
            let mut kernel = std::ffi::OsString::from("kernel=");
            kernel.push(elf);
            cmd.arg("--input").arg(kernel);
        }
        run(&mut cmd)?;
        let mut images = fs::read_dir(out)?
            .map(|e| e.map(|e| e.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        images.retain(|p| {
            matches!(
                p.extension().and_then(|s| s.to_str()),
                Some("pflash" | "rom")
            )
        });
        let [path] = images
            .try_into()
            .map_err(|_| format!("expected one flash image for {board}"))?;
        Ok(Image {
            path,
            plan: bundle.manifest.plan,
        })
    }
}
