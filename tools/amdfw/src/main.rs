// SPDX-License-Identifier: MIT OR Apache-2.0
use clap::Parser;
use fstart_amdfw_format::Soc;
use fstart_image_build::amd::{self, Blob, FlashRegion, Key, SingleLevelImage, apcb};
use std::path::PathBuf;

/// AMD firmware inspection, validation, APCB tooling, and Picasso partition assembly.
#[derive(Parser)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Assemble a Picasso partition fragment (not a whole-chip image).
    Pack(Box<PackArgs>),
    /// Inspect the selected firmware region and all selected directory levels.
    Inspect(ImageArgs),
    /// Validate reachable dependencies; optionally check a retained prefix.
    Validate(ImageArgs),
    /// Inspect or modify APCB v2/v3 binaries.
    #[command(subcommand)]
    Apcb(ApcbCommand),
}

#[derive(clap::Subcommand)]
enum ApcbCommand {
    /// Inspect an APCB v2 or v3 binary (header, groups, entries, tokens).
    Inspect(ApcbInspectArgs),
    /// Inject Picasso APCB v2 RAM-ID wiring and per-channel DDR4 SPDs.
    Inject(ApcbInjectArgs),
}

#[derive(clap::Args)]
struct ApcbInspectArgs {
    file: PathBuf,
    /// Print every v3 token (ID, name, value) in addition to entry summaries.
    #[arg(long)]
    tokens: bool,
}

#[derive(clap::Args)]
struct ApcbInjectArgs {
    #[arg(long)]
    template: PathBuf,
    #[arg(long)]
    output: PathBuf,
    /// Four NUMBER:MUX:BANK_CONTROL triples in bit order; decimal or 0x hex.
    #[arg(long, required = true, value_parser = gpio)]
    gpio: Vec<[u8; 3]>,
    #[arg(long)]
    spd_0_0: Option<PathBuf>,
    #[arg(long)]
    spd_0_1: Option<PathBuf>,
    #[arg(long)]
    spd_1_0: Option<PathBuf>,
    #[arg(long)]
    spd_1_1: Option<PathBuf>,
    #[arg(long)]
    hex: bool,
    #[arg(long)]
    strip_manufacturer: bool,
}

fn parse_soc(value: &str) -> Result<Soc, String> {
    Soc::from_name(value).ok_or_else(|| {
        let names: Vec<_> = Soc::ALL.iter().map(|s| s.name()).collect();
        format!(
            "unknown SoC {value:?}; expected one of: {}",
            names.join(", ")
        )
    })
}

#[derive(clap::Args)]
struct ImageArgs {
    image: PathBuf,
    #[arg(long, value_parser = parse_soc)]
    profile: Soc,
    /// Start of the selected image in a multi-image ROM.
    #[arg(long, default_value = "0", value_parser = hex32)]
    image_origin: u32,
    /// Defaults to the top-mapped 16-MiB window (or the smaller flash size).
    #[arg(long, value_parser = hex64)]
    physical_base: Option<u64>,
    #[arg(long, value_parser = hex32)]
    slot_origin: Option<u32>,
    /// Override combo and image slot selection for a platform not yet
    /// named by this CLI.
    #[arg(long, value_parser = hex32)]
    psp_id: Option<u32>,
    #[arg(long, value_parser = hex32)]
    chip_id: Option<u32>,
    #[arg(long, value_parser = hex32)]
    generation_mask: Option<u32>,
    #[arg(long, value_parser = hex32)]
    prefix_size: Option<u32>,
    /// A replacement reset slot, permitted outside the retained prefix.
    #[arg(long, requires = "reset_size", value_parser = hex32)]
    reset_offset: Option<u32>,
    #[arg(long, requires = "reset_offset", value_parser = hex32)]
    reset_size: Option<u32>,
}

/// Output is a partition fragment, not a full-chip image. Signed AMD
/// firmware is never modified or re-signed.
#[derive(clap::Args)]
struct PackArgs {
    #[arg(long)]
    config: PathBuf,
    #[arg(long)]
    source_root: PathBuf,
    #[arg(long)]
    blob_directory: Option<PathBuf>,
    #[arg(long)]
    output: PathBuf,
    #[arg(long)]
    reset_image: PathBuf,
    #[arg(long, value_parser = hex64)]
    reset_destination: u64,
    #[arg(long, default_value = "0x1000000", value_parser = hex32)]
    flash_size: u32,
    #[arg(long, default_value = "0xe20000", value_parser = hex32)]
    efs_offset: u32,
    #[arg(long, value_parser = hex32)]
    partition_end: u32,
    #[arg(long, default_value = "4")]
    spi_read_mode: u8,
    #[arg(long, default_value = "0")]
    spi_speed: u8,
    #[arg(long)]
    micron: bool,
    // Bit 28 selected by Picasso, bit 29 disables MP2 when not packaged.
    #[arg(long, value_parser = hex64)]
    soft_fuse: Option<u64>,
    #[arg(long)]
    secure_os: bool,
    #[arg(long)]
    mp2: bool,
    #[arg(long)]
    s0i3: bool,
    #[arg(long)]
    apcb: Vec<PathBuf>,
    #[arg(long)]
    microcode: Vec<PathBuf>,
    #[arg(long)]
    verstage: Option<PathBuf>,
    #[arg(long)]
    verstage_signature: Option<PathBuf>,
    #[arg(long, default_value = "0x2001000", value_parser = hex64)]
    apob_destination: u64,
    #[arg(long, requires = "shared_memory_size", value_parser = hex64)]
    shared_memory: Option<u64>,
    #[arg(long, requires = "shared_memory", value_parser = hex32)]
    shared_memory_size: Option<u32>,
    #[arg(long, requires = "apob_nv_size", value_parser = hex32)]
    apob_nv_offset: Option<u32>,
    #[arg(long, requires = "apob_nv_offset", value_parser = hex32)]
    apob_nv_size: Option<u32>,
    #[arg(long, requires = "psp_nv_size", value_parser = hex32)]
    psp_nv_offset: Option<u32>,
    #[arg(long, requires = "psp_nv_offset", value_parser = hex32)]
    psp_nv_size: Option<u32>,
}

fn hex64(value: &str) -> Result<u64, String> {
    let (digits, radix) = value.strip_prefix("0x").map_or((value, 10), |s| (s, 16));
    u64::from_str_radix(digits, radix).map_err(|e| e.to_string())
}

fn hex32(value: &str) -> Result<u32, String> {
    u32::try_from(hex64(value)?).map_err(|_| "number exceeds u32".into())
}

fn gpio(value: &str) -> amd::Result<[u8; 3]> {
    let bytes: Vec<_> = value
        .split(':')
        .map(|s| {
            let (s, base) = s.strip_prefix("0x").map_or((s, 10), |s| (s, 16));
            u8::from_str_radix(s, base).map_err(|e| e.to_string())
        })
        .collect::<amd::Result<_>>()?;
    bytes
        .try_into()
        .map_err(|_| "expected NUMBER:MUX:BANK_CONTROL".into())
}

fn read(path: &PathBuf) -> amd::Result<Vec<u8>> {
    std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn pack(a: PackArgs) -> amd::Result<()> {
    let text = std::fs::read_to_string(&a.config).map_err(|e| e.to_string())?;
    let files = amd::config::parse(
        &text,
        &a.source_root,
        a.blob_directory.as_deref(),
        amd::config::Options {
            secure_os: a.secure_os,
            mp2: a.mp2,
            s0i3: a.s0i3,
            secure_debug: false,
        },
    )?;
    let (mut psp, mut bios) = files.read()?;
    for (instance, path) in a.apcb.iter().enumerate() {
        bios.push(Blob {
            key: Key::new(
                0x60,
                0,
                u8::try_from(instance).map_err(|_| "too many APCBs")?,
            ),
            bytes: read(path)?,
        });
    }
    for (instance, path) in a.microcode.iter().enumerate() {
        bios.push(Blob {
            key: Key::new(
                0x66,
                0,
                u8::try_from(instance).map_err(|_| "too many microcodes")?,
            ),
            bytes: read(path)?,
        });
    }
    for (kind, path) in [
        (0x52, a.verstage.as_ref()),
        (0x53, a.verstage_signature.as_ref()),
    ] {
        if let Some(path) = path {
            psp.push(Blob {
                key: Key::new(kind, 0, 0),
                bytes: read(path)?,
            });
        }
    }
    let region = |offset: Option<u32>, size: Option<u32>| {
        offset
            .zip(size)
            .map(|(offset, size)| FlashRegion { offset, size })
    };
    let packed = SingleLevelImage {
        bios_directory: fstart_amdfw_format::efs::BiosDirectorySlot::Family17hModel10,
        flash_size: a.flash_size,
        efs_offset: a.efs_offset,
        partition_end: a.partition_end,
        spi_read_mode: a.spi_read_mode,
        spi_speed: a.spi_speed,
        micron: a.micron,
        soft_fuse: a
            .soft_fuse
            .unwrap_or((1 << 28) | if a.mp2 { 0 } else { 1 << 29 }),
        psp,
        bios,
        reset_image: read(&a.reset_image)?,
        reset_slot: None,
        reset_destination: a.reset_destination,
        apob_destination: a.apob_destination,
        shared_memory: a.shared_memory.zip(a.shared_memory_size),
        apob_nv: region(a.apob_nv_offset, a.apob_nv_size),
        psp_nv: region(a.psp_nv_offset, a.psp_nv_size),
    }
    .pack()?;
    // create_new prevents accidental overwrite of a backup or factory image.
    use std::io::Write;
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&a.output)
        .map_err(|e| format!("{}: {e}", a.output.display()))?;
    output.write_all(&packed.bytes).map_err(|e| e.to_string())?;
    println!(
        "partition fragment: offset=0x{:x} length=0x{:x} PSP=0x{:x} BIOS=0x{:x}",
        packed.offset,
        packed.bytes.len(),
        packed.psp_directory,
        packed.bios_directory
    );
    Ok(())
}

fn inspect(a: ImageArgs, validate: bool) -> amd::Result<()> {
    use fstart_amdfw_format::{
        BiosSource, Flash,
        directory::{Directory, Entry, bios},
    };
    let bytes = read(&a.image)?;
    let origin = a.image_origin as usize;
    let available = bytes
        .len()
        .checked_sub(origin)
        .filter(|&n| n > 0)
        .ok_or("image origin out of range")?;
    let mut profile = a.profile.profile();
    let mut source = a.profile.bios_source();
    if let Some(id) = a.psp_id {
        profile.psp_id = Some(id);
        if let BiosSource::ImageSlots(slots) = &mut source {
            slots.psp_id = id;
        }
    }
    if let Some(id) = a.chip_id {
        profile.chip_id = Some(id);
    }
    if let Some(mask) = a.generation_mask {
        profile.generation_mask = mask;
    }
    let base = a
        .physical_base
        .unwrap_or((1u64 << 32) - available.min(16 << 20) as u64);
    let mut flash = Flash::region(&bytes, origin, base, profile);
    if let Some(slot) = a.slot_origin {
        flash = flash.with_slot(slot as usize);
    }
    let error = |e| format!("invalid/unsupported firmware: {e:?}");
    let (efs, _) = flash.efs_checked().map_err(error)?;
    println!("EFS={efs:#x} origin={origin:#x} physical-base={base:#x}");
    fn table<E: Entry>(label: &str, dir: Directory<'_, E>) -> amd::Result<()> {
        println!(
            "{label}={:#x} header=v{} mode={} entries={}",
            dir.offset,
            dir.header.version(),
            dir.header.address_mode() as u8,
            dir.entries.len()
        );
        for entry in dir.entries {
            if entry.has_data() {
                let range = dir
                    .range(entry)
                    .map_err(|e| format!("{label} entry {:#x}: {e:?}", entry.kind()))?;
                println!(
                    "  type={:#04x} sub={} instance={} source={:#x}..{:#x}",
                    entry.kind(),
                    entry.subprogram(),
                    entry.instance(),
                    range.start,
                    range.end
                );
            } else {
                println!("  type={:#04x} value={:#x}", entry.kind(), entry.source());
            }
        }
        Ok(())
    }
    for dir in flash.psp_directories_from(source).map_err(error)?.iter() {
        table("PSP", dir)?;
    }
    for dir in flash.bios_directories_from(source).map_err(error)?.iter() {
        table("BIOS", dir)?;
        for entry in dir
            .entries
            .iter()
            .filter(|e| matches!(e.kind, bios::RESET_IMAGE | bios::APOB))
        {
            println!(
                "  handoff type={:#04x} destination={:#x} size={:#x} flags={:#x}",
                entry.kind,
                entry.destination(),
                entry.size.get(),
                entry.flags
            );
        }
    }
    if validate {
        let reset = a
            .reset_offset
            .zip(a.reset_size)
            .map(|(o, s)| {
                let end = o.checked_add(s).ok_or("reset slot overflow")?;
                Ok::<_, &str>(o as usize..end as usize)
            })
            .transpose()?;
        flash
            .validate_prefix(
                source,
                a.prefix_size.map_or(bytes.len(), |n| n as usize),
                reset,
            )
            .map_err(error)?;
        println!("reachable firmware dependencies validated");
    }
    Ok(())
}

fn inspect_apcb(a: ApcbInspectArgs) -> amd::Result<()> {
    use fstart_amdfw_format::apcb::{self, names, token, v2};
    let bytes = std::fs::read(&a.file).map_err(|e| format!("{}: {e}", a.file.display()))?;
    let ver = apcb::version(&bytes).map_err(|e| format!("APCB header: {e:?}"))?;
    let size = apcb::size(&bytes).map_err(|e| format!("APCB size: {e:?}"))?;
    let unique = apcb::unique_instance(&bytes).map_err(|e| format!("APCB unique: {e:?}"))?;
    let ok = apcb::checksum_ok(&bytes).map_err(|e| format!("APCB checksum: {e:?}"))?;
    println!(
        "{}: {:?} file={:#x} apcb_size={:#x} unique={:#010x} checksum_ok={ok}",
        a.file.display(),
        ver,
        bytes.len(),
        size,
        unique
    );
    if let Ok(Some(gpio)) = v2::read_gpio_id(&bytes) {
        println!("  v2 GPIO RAM-ID: {gpio:?}");
    }
    apcb::walk(&bytes, |entry| {
        let tok_count = token::kind_of(entry).map(|k| (k, entry.data.len() / token::TOKEN_SIZE));
        let v2_param_count = if ver == apcb::Version::V2
            && v2::param_type::is_param_entry(entry.group, entry.kind)
        {
            let mut n = 0usize;
            v2::for_each_entry_param(&bytes[entry.data.clone()], |_| {
                n += 1;
                false
            })
            .ok()
            .map(|()| n)
        } else {
            None
        };
        println!(
            "  group={:#06x} kind={:#06x} inst={} prio={:#04x} board={:#06x} data={:#x}..{:#x} ({}B){}",
            entry.group,
            entry.kind,
            entry.instance,
            entry.priority_mask,
            entry.board_mask,
            entry.data.start,
            entry.data.end,
            entry.data.len(),
            match (tok_count, v2_param_count) {
                (Some((k, n)), _) => format!(" tokens={n} ({k:?})"),
                (None, Some(n)) => format!(" params={n}"),
                (None, None) => String::new(),
            }
        );
        if a.tokens && tok_count.is_some() {
            for (id, value) in token::entry_tokens(&bytes, entry) {
                let name = names::name(id).unwrap_or("?");
                println!("    {id:#010x} {name} = {value:#x} ({value})");
            }
        }
        if a.tokens && v2_param_count.is_some() {
            let _ = v2::for_each_entry_param(&bytes[entry.data.clone()], |p| {
                println!(
                    "    token={:#06x} size={}B tp={} = {:#x} ({})",
                    p.token, p.size, p.time_point, p.value, p.value
                );
                false
            });
        }
        false
    })
    .map_err(|e| format!("APCB walk: {e:?}"))?;
    Ok(())
}

fn inject_apcb(a: ApcbInjectArgs) -> amd::Result<()> {
    let gpio = a
        .gpio
        .try_into()
        .map_err(|_| "exactly four --gpio triples are required")?;
    let template = std::fs::read(a.template).map_err(|e| e.to_string())?;
    let mut spds = [[None; 2]; 2];
    for (i, path) in [a.spd_0_0, a.spd_0_1, a.spd_1_0, a.spd_1_1]
        .into_iter()
        .enumerate()
    {
        if let Some(path) = path {
            let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            spds[i / 2][i % 2] = Some(if a.hex {
                apcb::parse_spd_hex(std::str::from_utf8(&bytes).map_err(|e| e.to_string())?)?
            } else {
                bytes
                    .try_into()
                    .map_err(|_| "binary SPD must be 512 bytes")?
            });
        }
    }
    let borrowed = spds
        .each_ref()
        .map(|row| row.each_ref().map(Option::as_ref));
    let output = apcb::inject(&template, gpio, borrowed, a.strip_manufacturer)?;
    use std::io::Write;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(a.output)
        .map_err(|e| e.to_string())?
        .write_all(&output)
        .map_err(|e| e.to_string())
}

fn run(a: Command) -> amd::Result<()> {
    match a {
        Command::Inspect(a) => inspect(a, false),
        Command::Validate(a) => inspect(a, true),
        Command::Pack(a) => pack(*a),
        Command::Apcb(ApcbCommand::Inspect(a)) => inspect_apcb(a),
        Command::Apcb(ApcbCommand::Inject(a)) => inject_apcb(a),
    }
}

fn main() {
    if let Err(error) = run(Args::parse().command) {
        eprintln!("amdfw: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspection_parses_soc_profiles_including_turin() {
        for (name, expected) in [
            ("siena", fstart_amdfw_format::Profile::SIENA),
            ("genoa", fstart_amdfw_format::Profile::GENOA),
            ("turin", fstart_amdfw_format::Profile::TURIN),
        ] {
            let args = Args::try_parse_from(["amdfw", "inspect", "vendor.rom", "--profile", name])
                .unwrap();
            let Command::Inspect(args) = args.command else {
                panic!("not an inspection command");
            };
            assert_eq!(args.profile.profile(), expected);
            assert_eq!(
                args.profile.bios_source(),
                fstart_amdfw_format::efs::BiosDirectorySlot::Family19h.into()
            );
        }
    }

    #[test]
    fn apcb_subcommands_parse() {
        let inspect =
            Args::try_parse_from(["amdfw", "apcb", "inspect", "board.apcb", "--tokens"]).unwrap();
        assert!(matches!(
            inspect.command,
            Command::Apcb(ApcbCommand::Inspect(ApcbInspectArgs { tokens: true, .. }))
        ));

        let inject = Args::try_parse_from([
            "amdfw",
            "apcb",
            "inject",
            "--template",
            "in.apcb",
            "--output",
            "out.apcb",
            "--gpio",
            "1:2:3",
            "--gpio",
            "4:5:6",
            "--gpio",
            "7:8:9",
            "--gpio",
            "10:11:12",
        ])
        .unwrap();
        assert!(matches!(
            inject.command,
            Command::Apcb(ApcbCommand::Inject(_))
        ));
    }
}
