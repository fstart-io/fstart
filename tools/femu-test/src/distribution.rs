//! Assemble with the fbuild shipped alongside the selected bundles. The two
//! fixture tools are built from the same checkout as this runner.
use crate::{Options, Result, runner::Case};
use fstart_image_build::{
    build_plan::{BuildPlan, ImageOperation},
    bundle::Bundle,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub struct Distribution<'a> {
    pub options: &'a Options,
    pub tmp: &'a Path,
    helpers: PathBuf,
}

impl<'a> Distribution<'a> {
    pub fn open(options: &'a Options, tmp: &'a Path) -> Result<Self> {
        run(Command::new("tar")
            .arg("-C")
            .arg(tmp)
            .arg("-xzf")
            .arg(options.distribution.join("host-tools-linux-x86_64.tar.gz"))
            .arg("fbuild"))?;
        let helpers = std::env::current_exe()?.with_file_name("examples");
        Ok(Self {
            options,
            tmp,
            helpers,
        })
    }
}

pub enum Input<'a> {
    SeaBios,
    Crabios,
    Uefi,
    Elf(&'a Path),
    PairedStages,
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
            Input::Uefi | Input::PairedStages => "uefi-ui",
        };
        let bundle = self
            .dist
            .options
            .distribution
            .join(format!("{board}-{payload}.bundle.zip"));
        let bytes = fs::read(&bundle).map_err(|e| format!("{}: {e}", bundle.display()))?;
        let manifest = Bundle::decode(&bytes)?.manifest;
        if manifest.board != board || manifest.payload != payload {
            return Err(format!("{}: wrong board or payload", bundle.display()).into());
        }
        let out = self.work.join("image");
        let mut cmd = self.command(&self.dist.tmp.join("fbuild"))?;
        cmd.arg("compose-bundle")
            .arg("--bundle")
            .arg(&bundle)
            .arg("--out")
            .arg(&out);
        // These take the PSP firmware of a vendor image, here an inert one.
        let paired = matches!(input, Input::PairedStages);
        if !paired
            && manifest.plan.images.iter().any(|step| {
                matches!(
                    step.operation,
                    ImageOperation::AmdEfs(_) | ImageOperation::AmdHalvedFlash(_)
                )
            })
        {
            let donor = self.work.join("inert.rom");
            run(self
                .command(&self.dist.helpers.join("amd-parity-donor"))?
                .arg(&bundle)
                .arg(&donor))?;
            cmd.arg("--donor").arg(donor);
        }
        match input {
            Input::SeaBios | Input::Crabios | Input::Uefi => (),
            Input::Elf(elf) => {
                let mut kernel = std::ffi::OsString::from("kernel=");
                kernel.push(elf);
                cmd.arg("--input").arg(kernel);
            }
            Input::PairedStages => {
                // S4056 donor import requires exact vendor halves. Its test
                // tool runs the published image plan with inert files instead.
                let path = self.work.join("paired.rom");
                run(self
                    .command(&self.dist.helpers.join("femu-s4056"))?
                    .arg(bundle)
                    .arg(&path))?;
                return Ok(Image {
                    path,
                    plan: manifest.plan,
                });
            }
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
            plan: manifest.plan,
        })
    }
}
