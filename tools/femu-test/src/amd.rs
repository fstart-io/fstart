//! Host checks start after femu's modeled PSP handoff, with DRAM ready.
use crate::{
    Result,
    distribution::{Image, Input},
    runner::{Case, Evidence, FlashPolicy::*, require},
};
use fstart_image_build::build_plan::ImageOperation;
use std::{fs, ops::Range, path::Path};

fn nvram(image: &Image) -> Result<Range<usize>> {
    // Only the final operation describes the complete flash, not the FFS it consumes.
    let region = match image.plan.images.last().map(|step| &step.operation) {
        Some(ImageOperation::AmdEfs(halves)) => halves[0].nvram.map(|r| (r.offset, r.size)),
        Some(ImageOperation::AmdHalvedFlash(pair)) => {
            pair.compose.nvram.map(|r| (r.flash_offset, r.size))
        }
        _ => None,
    };
    let (offset, size) = region.ok_or("no variable store in flash plan")?;
    Ok(usize::try_from(offset)?
        ..usize::try_from(offset.checked_add(size).ok_or("store overflow")?)?)
}

enum Probe {
    /// A legacy boot sector, through crabios.
    Bios,
    Discover,
    Enroll(Range<usize>),
    WriteProtected,
    Store(Range<usize>),
    Restore,
    FirstLinkDown(Range<usize>),
}

fn server(case: &Case, machine: &str, image: &Path, probe: Probe) -> Result<(Evidence, String)> {
    let disk = case.asset(match probe {
        Probe::Bios => "bios",
        _ => "uefi",
    })?;
    let discover = || case.boot(machine, image, "Found 1 boot entries");
    let read_slot = match probe {
        Probe::FirstLinkDown(_) => " slot=m2-2",
        _ => "",
    };
    let (mut boot, name, policy) = match probe {
        Probe::Bios => (
            case.boot(machine, image, "FEMU: read over INT 13h")?,
            machine,
            Unchanged,
        ),
        Probe::Discover => (discover()?, machine, Unchanged),
        Probe::Enroll(store) => (discover()?, machine, MayChange(store)),
        Probe::WriteProtected => {
            let mut boot = discover()?;
            boot.command.arg("--spi-lock");
            (boot, "protected", Unchanged)
        }
        Probe::Store(store) => (
            case.boot(machine, image, "FEMU: variable stored")?,
            "store",
            MayChange(store),
        ),
        Probe::Restore => (
            case.boot(machine, image, "FEMU: variable restored")?,
            "restore",
            Unchanged,
        ),
        Probe::FirstLinkDown(store) => {
            // --disk fills m2-1. Attach the same bootable ESP to m2-2.
            let mut boot = discover()?;
            boot.command
                .arg("--nvme")
                .arg(format!("m2-2={}", disk.display()))
                .args(["--nvme-fault", "m2-1=training"]);
            (boot, machine, MustChange(store))
        }
    };
    let events = case.work.join(format!("{name}.events"));
    boot.command
        .args(["--cores", "2", "--disk"])
        .arg(disk)
        .arg("--event-log")
        .arg(&events);
    let evidence = boot.save(name, policy)?;
    require(&evidence.console, &["permanent SMI returned on all 2 CPUs"])?;
    let mut disk_read = false;
    for line in evidence.console.lines().filter(|l| l.starts_with("nvme: ")) {
        require(line, &["(0 dma violations)"])?;
        let (reads, _) = line
            .trim_start_matches("nvme: ")
            .split_once(" reads,")
            .ok_or("missing NVMe counters")?;
        disk_read |= reads.parse::<u64>()? > 0 && line.ends_with(read_slot);
    }
    if !disk_read {
        return Err(format!("{machine}: no NVMe reads{read_slot}").into());
    }
    Ok((evidence, fs::read_to_string(events)?))
}

pub fn mj11(case: &Case) -> Result {
    let image = case.compose("gigabyte-mj11-ec1", Input::Uefi)?;
    let store = nvram(&image)?;
    let (locked, events) = server(case, "mj11", &image.path, Probe::WriteProtected)?;
    require(
        &locked.console,
        &["BMC power restore policy", "variables will be volatile"],
    )?;
    let blocked = format!(
        "SPI100 BLOCKED (write_protected) addr={:#x} len=0x1000",
        store.start
    );
    require(&events, &[&blocked])?;
    let (saved, _) = server(case, "mj11", &image.path, Probe::Store(store))?;
    server(case, "mj11", &saved.flash, Probe::Restore)?;
    Ok(())
}

pub fn mj11_crabios(case: &Case) -> Result {
    let image = case.compose("gigabyte-mj11-ec1", Input::Crabios)?;
    server(case, "mj11", &image.path, Probe::Bios)?;
    Ok(())
}

pub fn s8030(case: &Case) -> Result {
    let image = case.compose("tyan-s8030", Input::Uefi)?;
    // Milan starts from the upper half but must read the same FFS and store
    // Rome used in the lower half, through the high ROM3 mapping.
    let (rome, _) = server(
        case,
        "s8030-rome",
        &image.path,
        Probe::Enroll(nvram(&image)?),
    )?;
    require(
        &rome.console,
        &[
            "rome ramstage: entered",
            "mounting memory-mapped FFS at 0xff600000",
            "AST2500: native 1024x768",
            "Default keys enrolled and persisted successfully",
        ],
    )?;
    let (milan, _) = server(case, "s8030-milan", &rome.flash, Probe::Discover)?;
    require(
        &milan.console,
        &[
            "milan ramstage: entered",
            "mounting memory-mapped FFS at 0xfd00600000",
            "AST2500: native 1024x768",
            "Loaded Secure Boot keys: PK=1",
        ],
    )
}

pub fn s8040(case: &Case) -> Result {
    let image = case.compose("tyan-s8040", Input::Uefi)?;
    let (boot, events) = server(
        case,
        "s8040",
        &image.path,
        Probe::FirstLinkDown(nvram(&image)?),
    )?;
    if !events
        .lines()
        .any(|l| l.contains("MPIO NVMe m2-1 ") && l.ends_with(" down training"))
    {
        return Err("no training failure on m2-1".into());
    }
    if !boot
        .console
        .lines()
        .any(|line| line == "nvme: 0 reads, 0 writes (0 dma violations) slot=m2-1")
    {
        return Err("expected an idle m2-1 controller".into());
    }
    require(
        &boot.console,
        &[
            "siena ramstage: entered",
            "PSP locked the DF and SMM",
            "Default keys enrolled and persisted successfully",
        ],
    )
}

pub fn s4056(case: &Case) -> Result {
    let image = case.compose("msi-s4056", Input::PairedStages)?;
    for (soc, window, port) in [
        ("genoa", "0x0", "00:05.1"),
        ("turin", "0x1000000", "20:03.1"),
    ] {
        let machine = format!("s4056-{soc}");
        let (boot, events) = server(case, &machine, &image.path, Probe::Discover)?;
        require(
            &boot.console,
            &[
                &format!("{soc} ramstage: entered"),
                &format!("window={window} "),
            ],
        )?;
        // Unlike Turin, Genoa warns and continues without a matching patch.
        if soc == "genoa" {
            require(&boot.console, &["rs: microcode patch 0x1"])?;
        }
        require(&events, &[&format!("MPIO NVMe m2-1 {port} lane=128 up")])?;
        for command in ["(LOCK_DF_REG)", "(SMM_LOCK)", "(BOOT_DONE)"] {
            if !events
                .lines()
                .filter_map(|line| line.split_once("PSP cmd="))
                .any(|(_, reply)| reply.contains(command) && reply.ends_with("status=0x0"))
            {
                return Err(format!("{soc}: missing successful PSP {command}").into());
            }
        }
    }
    Ok(())
}
