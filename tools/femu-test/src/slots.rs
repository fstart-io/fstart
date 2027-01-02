//! Boot the factory image and independently damage each boot dependency. femu's
//! --slot selects a PSP directory, not the software slots under test.
use crate::{
    Result,
    runner::{Case, require},
};
use fstart_amdfw_format::{HALF_SIZE, Profile, ROM2_BASE, booted_half, efs::BiosDirectorySlot};
use fstart_image_build::{
    boot_test::{SlotDamage, TargetSlot},
    deployment,
    slots::{SlotLayout, apply_slot_damage},
};
use fstart_stage::slot::tries;
use std::{
    cell::RefCell,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

/// The actual RTC image saved by femu. Use the same request encoder as Linux.
struct Cmos(RefCell<[u8; 256]>);

impl tries::Ram for Cmos {
    fn read(&self, index: u8) -> u8 {
        self.0.borrow()[usize::from(index)]
    }
    fn write(&self, index: u8, value: u8) {
        self.0.borrow_mut()[usize::from(index)] = value;
    }
}

#[derive(Clone, Copy)]
enum Hardware {
    Intel(&'static str),
    Amd,
}

#[derive(Clone)]
pub struct Image {
    path: PathBuf,
    hardware: Hardware,
    flash_size: usize,
    layout: SlotLayout,
}

pub fn matrix(manifests: &[PathBuf]) -> Result<Vec<(&'static str, Image)>> {
    use Hardware::*;
    let mut cases = Vec::new();
    for path in manifests {
        let (board, size, copies, layout, ro) = deployment::inspect(&fs::read(path)?)?;
        let (hardware, models): (_, &[&str]) = match board.as_str() {
            "lenovo-x220" => (Intel("ddr3"), &["x220"]),
            "lenovo-t430" => (Intel("ddr3"), &["t430"]),
            "lenovo-t480" => (Intel("ddr4"), &["t480"]),
            "tyan-s8030" => (Amd, &["s8030-rome", "s8030-milan"]),
            "tyan-s8040" => (Amd, &["s8040"]),
            "msi-s4056" => (Amd, &["s4056-genoa", "s4056-turin"]),
            "gigabyte-mj11-ec1" => (Amd, &["mj11"]),
            "gmktec-k11" => (Amd, &["k11"]),
            "framework-lotus" => (Amd, &["fw16"]),
            "msi-ms7b90" => (Amd, &["ms7b90-matisse", "ms7b90-vermeer", "ms7b90-5950x"]),
            "asrock-turin2d24tm3" => (Amd, &["turin2d24tm3"]),
            _ => return Err(format!("no femu model for {board}").into()),
        };
        if ro >= size || !matches!(copies, 1 | 2) {
            return Err(format!("{board}: expected an RO/A or RO/A/B deployment").into());
        }
        layout
            .validate(ro.try_into()?)
            .map_err(|e| format!("{board}: {e:?}"))?;
        let path = path.with_file_name(match hardware {
            Intel(_) => format!("{board}-{}m.pflash", size >> 20),
            Amd => format!("{board}.rom"),
        });
        if size.checked_mul(copies.try_into()?) != Some(fs::metadata(&path)?.len()) {
            return Err(format!("{}: flash size differs from deployment", path.display()).into());
        }
        let image = Image {
            path,
            hardware,
            flash_size: size.try_into()?,
            layout,
        };
        // A donor can contain just one generation. Resolve the actual EFS
        // instead of running a model that has no boot ROM in this image.
        let profiles = match board.as_str() {
            "tyan-s8030" => Some([
                Profile::for_slot(BiosDirectorySlot::Family17hModel30),
                // Milan checks bit 1, independently of Rome's bit 0.
                Profile {
                    generation_mask: 2,
                    ..Profile::for_slot(BiosDirectorySlot::Family19h)
                },
            ]),
            "msi-s4056" => Some([Profile::GENOA, Profile::TURIN]),
            _ => None,
        };
        let mut selected = models.to_vec();
        if let Some(profiles) = profiles {
            let flash = fs::read(&image.path)?;
            let mut origins = std::collections::BTreeSet::new();
            selected.clear();
            for (&model, profile) in models.iter().zip(profiles) {
                if let Some(origin) = booted_half(&flash, ROM2_BASE, profile, &[0, HALF_SIZE]) {
                    selected.push(model);
                    origins.insert(origin);
                }
            }
            if origins.len() != copies {
                return Err(format!("{board}: not every flash half has a matching model").into());
            }
        }
        for model in selected {
            if cases.iter().any(|(name, _)| *name == model) {
                return Err(format!("duplicate deployment for {model}").into());
            }
            cases.push((model, image.clone()));
        }
    }
    Ok(cases)
}

impl Image {
    pub fn test(self, case: &Case, model: &str) -> Result {
        let mut flash = fs::read(&self.path)?;
        writeln!(&case.log, "{}: {:?}", self.path.display(), self.layout)?;
        // Intel needs a valid BIOS region to protect RO. Only fill erased
        // padding, never replace the descriptor of a complete factory ROM.
        if let Hardware::Intel(_) = self.hardware {
            let ifd = flash.get_mut(..4096).ok_or("truncated Intel flash")?;
            if ifd.iter().all(|&b| b == 0xff) {
                let descriptor = fs::read(case.asset(&format!("intel/{model}.ifd"))?)?;
                if descriptor.len() != ifd.len() {
                    return Err("expected a 4 KiB Intel descriptor".into());
                }
                ifd.copy_from_slice(&descriptor);
            }
        }
        let image = case.work.join("flash.rom");
        fs::write(&image, &flash)?;
        self.boot(case, model, &image, "slot A")?;
        let rtc = case.work.join("cmos.bin");
        let cmos = Cmos(RefCell::new(
            fs::read(&rtc)?
                .try_into()
                .map_err(|_| "invalid RTC image")?,
        ));
        if !tries::request_recovery(&cmos) {
            return Err("no initialized trial record".into());
        }
        fs::write(&rtc, cmos.0.into_inner())?;
        writeln!(
            &case.log,
            "request recovery with a healthy A, then reset again"
        )?;
        self.boot(case, model, &image, "RO recovery")?;
        self.boot(case, model, &image, "slot A")?;
        let fallback = if self.layout.is_ab() {
            "slot B"
        } else {
            "RO recovery"
        };
        let damage = |bytes: &mut [u8], slot, fault| -> Result {
            for copy in bytes.chunks_exact_mut(self.flash_size) {
                apply_slot_damage(copy, self.layout, slot, fault)?;
            }
            Ok(())
        };
        for fault in [SlotDamage::CorruptStage, SlotDamage::CorruptPostcar] {
            if fault == SlotDamage::CorruptPostcar && matches!(self.hardware, Hardware::Amd) {
                continue;
            }
            let mut damaged = flash.clone();
            writeln!(&case.log, "slot A: {fault:?}")?;
            damage(&mut damaged, TargetSlot::A, fault)?;
            fs::write(&image, damaged)?;
            self.boot(case, model, &image, fallback)?;
        }
        damage(&mut flash, TargetSlot::A, SlotDamage::CorruptDirectory)?;
        fs::write(&image, &flash)?;
        self.boot(case, model, &image, fallback)?;
        if !self.layout.is_ab() {
            return Ok(());
        }
        damage(&mut flash, TargetSlot::B, SlotDamage::CorruptRoot)?;
        fs::write(&image, flash)?;
        self.boot(case, model, &image, "RO recovery")
    }

    fn boot(&self, case: &Case, model: &str, path: &Path, region: &str) -> Result {
        let marker = format!("boot: region={region}");
        writeln!(&case.log, "\nExpect {marker}")?;
        let rtc = case.work.join("cmos.bin");
        let keep_rtc = |cmd: &mut std::process::Command| {
            if rtc.exists() {
                cmd.arg("--cmos").arg(&rtc);
            }
            cmd.arg("--save-cmos").arg(&rtc);
        };
        match self.hardware {
            Hardware::Amd => {
                let mut boot = case.boot(model, path, &marker)?;
                keep_rtc(&mut boot.command);
                boot.command.arg("--fast-forward");
                require(&boot.run()?, &[&marker])
            }
            Hardware::Intel(spd) => {
                // ThinkPads have no serial firmware console. The slot handoff
                // and memory console live in StageWindows::LEGACY's DRAM store.
                let store = case.work.join(format!("{region}.store"));
                let mut boot = case.emulate(model, path)?;
                keep_rtc(&mut boot.command);
                boot.command
                    .arg("--dump")
                    .arg(format!("5200000+400000={}", store.display()));
                let dimm = case.asset(&format!("intel/{spd}.spd"))?;
                boot.command
                    .arg("--spd")
                    .arg(format!("50={}", dimm.display()));
                // Unlike a serial milestone, a dump waits for the entire
                // instruction budget, including the halt payload's idle loop.
                boot.run_for(std::time::Duration::from_secs(1200))?;
                let bytes = fs::read(store)?;
                // The handoff is the first store entry, before the console.
                // The cached stage farther on also contains the FSSH literal.
                let header = bytes.get(..4096).ok_or("no DRAM firmware store")?;
                if !header.windows(4).any(|magic| magic == b"FSSH") {
                    return Err("no slot handoff in firmware store".into());
                }
                // Keep complete console records, not binary data from ACPI
                // tables and cached stages sharing the same store.
                let text = String::from_utf8_lossy(&bytes);
                let console = text
                    .lines()
                    .filter(|line| line.starts_with('[') && line.contains("] "))
                    .filter(|line| line.bytes().all(|b| b.is_ascii_graphic() || b == b' '))
                    .collect::<Vec<_>>()
                    .join("\n");
                writeln!(&case.log, "{console}")?;
                require(&console, &["ramstage: entered", &marker])
            }
        }
    }
}
