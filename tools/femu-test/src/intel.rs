//! ThinkPad reset, memory training and disk handoff checks.
use crate::{
    Result,
    distribution::{Image, Input, run},
    runner::{Boot, Case, FlashPolicy::*, require},
};
use fstart_core::{FlashLayout, board::mutable_prefix_size};
use std::{
    fs,
    ops::Range,
    path::{Path, PathBuf},
};

const LOCKED: &str = "FEMU: BILD=1 SPI_LOCK=1 readback complete";
const SMI: &str = "permanent SMI returned on all 2 CPUs";

// Read the receive-enable timing from femu's C0DRT1 snapshot, not the
// driver's private register block.
tock_registers::register_bitfields![u32,
    C0DRT1 [RCVEN_COARSE OFFSET(24) NUMBITS(4) []]
];

#[derive(Clone, Copy)]
enum ThinkPad {
    X60,
    X61,
    X220,
}
use ThinkPad::*;

impl ThinkPad {
    fn machine(self) -> &'static str {
        match self {
            X60 => "x60",
            X61 => "x61",
            X220 => "x220",
        }
    }

    fn compose(self, case: &Case, input: Input) -> Result<Image> {
        case.compose(&format!("lenovo-{}", self.machine()), input)
    }

    fn boot<'a>(self, case: &'a Case, image: &'a Path, marker: &str) -> Result<Boot<'a>> {
        let mut boot = case.boot(self.machine(), image, marker)?;
        let (spd, slots): (_, &[&str]) = match self {
            X220 => (case.asset("intel/ddr3.spd")?, &["50", "51"]),
            X60 | X61 => (case.asset("intel/ddr2.spd")?, &["50"]),
        };
        for slot in slots {
            boot.command
                .arg("--spd")
                .arg(format!("{slot}={}", spd.display()));
        }
        Ok(boot)
    }

    fn handoff<'a>(self, case: &'a Case, image: &'a Path) -> Result<Boot<'a>> {
        let marker = match self {
            X61 => "readback complete",
            X60 | X220 => LOCKED,
        };
        let mut boot = self.boot(case, image, marker)?;
        boot.command
            .arg("--disk")
            .arg(case.asset(&format!("intel/{}.img", self.machine()))?);
        Ok(boot)
    }
}

impl Case<'_> {
    // Only the named prefix of the BIOS region may change. In particular,
    // the X220 SeaBIOS boot must not touch the adjacent variable store.
    fn with_ifd(&self, image: &Image, names: &[&str]) -> Result<(PathBuf, Range<usize>)> {
        let ffs = image.plan.ffs_assembly()?;
        let FlashLayout::IntelIfd(layout) =
            ffs.flash.as_ref().ok_or("missing flash layout")?.decode()?
        else {
            return Err("expected descriptor-mode flash".into());
        };
        let bios = layout.bios_region().ok_or("missing BIOS region")?;
        let regions = ffs
            .build
            .mutable_regions
            .get(..names.len())
            .ok_or("missing mutable regions")?;
        if !regions
            .iter()
            .map(|r| r.name.as_str())
            .eq(names.iter().copied())
        {
            return Err(format!("expected BIOS prefix {names:?}").into());
        }
        let size = mutable_prefix_size(regions, bios.offset)?;
        if size > bios.size {
            return Err("mutable prefix exceeds BIOS region".into());
        }
        let rom = self.work.join("descriptor.rom");
        run(self
            .command(&self.dist.options.femu_dir.join("examples/with-ifd"))?
            .arg(&image.path)
            .arg(format!("{:x}", bios.offset))
            .stdout(fs::File::create(&rom)?))?;
        Ok((
            rom,
            usize::try_from(bios.offset)?..usize::try_from(bios.offset + size)?,
        ))
    }
}

pub fn x60(case: &Case) -> Result {
    let image = X60.compose(case, Input::SeaBios)?;
    case.boot(X60.machine(), &image.path, "DRAM init failed")?
        .run()?;
    let train = |delay: &str| -> Result<u32> {
        let snapshot = case.work.join(format!("{delay}.tsv"));
        let mut boot = X60.boot(case, &image.path, "DRAM ready")?;
        boot.command
            .args(["--x60-preamble", delay, "--snapshot"])
            .arg(&snapshot);
        boot.run()?;
        let text = fs::read_to_string(snapshot)?;
        if !text.lines().any(|l| l == "hpet+00000010/4\t1") {
            return Err("HPET not enabled".into());
        }
        let drt = text
            .lines()
            .find_map(|l| l.strip_prefix("mchbar+00000114/4\t"))
            .ok_or("missing C0DRT1")?;
        Ok(C0DRT1::RCVEN_COARSE.read(u32::from_str_radix(drt, 16)?))
    };
    let early = train("8")?;
    let late = train("12")?;
    if late != early + 1 {
        return Err(
            format!("expected one clock of training movement, got {early} and {late}").into(),
        );
    }
    X60.handoff(case, &image.path)?.save("handoff", Unchanged)?;
    Ok(())
}

/// crabios instead of SeaBIOS. It has no IDE driver: the disk is on the SATA
/// port, which fstart runs in AHCI mode.
pub fn x60_crabios(case: &Case) -> Result {
    let image = X60.compose(case, Input::Crabios)?;
    let mut sata = X60.handoff(case, &image.path)?;
    sata.command.arg("--x60-ahci");
    sata.save("sata", Unchanged)?;
    let mut usb = X60.boot(case, &image.path, LOCKED)?;
    usb.command
        .arg("--usb-disk")
        .arg(case.asset("intel/x60.img")?);
    usb.save("usb", Unchanged)?;
    Ok(())
}

pub fn x61(case: &Case) -> Result {
    let image = X61.compose(case, Input::SeaBios)?;
    let refused = X61
        .boot(case, &image.path, "SeaBIOS")?
        .save("refused", Unchanged)?;
    require(
        &refused.console,
        &["memory cache: commit failed", "S3 withheld"],
    )?;
    let (rom, cache) = case.with_ifd(&image, &["mrc-cache"])?;
    let cold = X61
        .boot(case, &rom, "SeaBIOS")?
        .save("cold", MayChange(cache))?;
    require(
        &cold.console,
        &[
            "training cache miss",
            "memory cache: committed and verified",
            SMI,
        ],
    )?;
    let replay = X61.handoff(case, &cold.flash)?.save("replay", Unchanged)?;
    require(
        &replay.console,
        &["training cache hit", "memory cache: already current"],
    )?;
    if !replay.console.contains(LOCKED) {
        let bits = replay
            .console
            .lines()
            .find_map(|line| {
                line.strip_prefix("FEMU: BILD=")?
                    .split_once(" readback complete")
            })
            .map(|(bits, _)| bits)
            .ok_or("no ICH8 lock readback")?;
        eprintln!(
            "::warning::X61 handed off without both SPI and BIOS interface locks: BILD={bits}"
        );
    }
    Ok(())
}

pub fn x220(case: &Case) -> Result {
    let image = X220.compose(case, Input::SeaBios)?;
    let (rom, cache) = case.with_ifd(&image, &["mrc-cache"])?;
    let cold = X220.handoff(case, &rom)?.save("cold", MustChange(cache))?;
    X220.boot(case, &cold.flash, "SeaBIOS")?
        .save("replay", Unchanged)?;
    Ok(())
}

pub fn variables(case: &Case) -> Result {
    let disk = case.asset("uefi")?;
    let image = X220.compose(case, Input::Uefi)?;
    let (rom, writable) = case.with_ifd(&image, &["mrc-cache", "varstore"])?;
    let mut boot = X220.boot(case, &rom, "FEMU: variable stored")?;
    boot.command.arg("--disk").arg(&disk);
    let saved = boot.save("store", MayChange(writable))?;
    let mut boot = X220.boot(case, &saved.flash, "FEMU: variable restored")?;
    boot.command.arg("--disk").arg(disk);
    boot.save("restore", Unchanged)?;
    Ok(())
}
