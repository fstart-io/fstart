use clap::{Args, ValueEnum};
use fstart_image_build::image_steps::{ImageMode, Release};
use fstart_image_build::plan::{BuildSelection, CompilerFileSelection};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PayloadChoice {
    Uefi,
    UefiUi,
    UefiBasic,
    Linux,
    /// crabios, a legacy PC BIOS linked into the x86 stage.
    Crabios,
    /// coreboot payload ELF from `--kernel`, e.g. SeaBIOS.
    Coreboot,
    /// Bare ELF from `--kernel`, entered at its entry point with no
    /// arguments, e.g. a TamaGo image.
    Elf,
    Halt,
}

/// Build-time log verbosity, compiled into every stage as `FSTART_LOG_LEVEL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum LogLevel {
    Off,
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

/// Opt-in debug facilities a platform compiles in (`--debug`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DebugOption {
    /// EHCI debug port console on supported platforms.
    Ehci,
    /// A log every stage appends to a reserved SPI flash region, read back
    /// with a programmer (coreboot `CONSOLE_SPI_FLASH`).
    FlashConsole,
}

impl DebugOption {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ehci => "ehci",
            Self::FlashConsole => "flash-console",
        }
    }
}

impl LogLevel {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }
}

impl PayloadChoice {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Uefi => "uefi",
            Self::UefiUi => "uefi-ui",
            Self::UefiBasic => "uefi-basic",
            Self::Linux => "linux",
            Self::Crabios => "crabios",
            Self::Coreboot => "coreboot",
            Self::Elf => "elf",
            Self::Halt => "halt",
        }
    }
}

/// Flash layout selected at assembly, independent of the compiled payload.
#[derive(Debug, Default, Clone, Copy, ValueEnum)]
pub enum Layout {
    #[default]
    Plain,
    /// One writable slot. Repair from RO only, no inactive slot for a live update.
    RoA,
    #[value(name = "ro-a-b", alias = "ro-ab")]
    RoAb,
}

impl From<Layout> for fstart_image_build::x86_flash::SlotLayoutKind {
    fn from(layout: Layout) -> Self {
        match layout {
            Layout::Plain => Self::Plain,
            Layout::RoA => Self::RoA,
            Layout::RoAb => Self::RoAB,
        }
    }
}

/// Build-time firmware plan and compiler policy selected from the fbuild CLI.
///
/// The SMBIOS date defaults to the current UTC date. Direct x86 Linux fields
/// are optional: the omitted kernel address falls back to platform policy and
/// an omitted command line means no command line. The zero-page address is
/// fixed by Intel platform policy rather than exposed as an unchecked physical
/// memory override.
#[derive(Debug, Clone, Args)]
pub struct PlanArgs {
    /// Factory flash layout, or the layout of the installed ROM for updates.
    #[arg(long, value_enum, default_value = "plain")]
    pub layout: Layout,
    /// Explicit compiler file namespace and path; repeat as ENV=PATH.
    /// The selected platform must bind each request unchanged, without fallback.
    #[arg(long = "compiler-input", value_parser = CompilerFileSelection::parse)]
    pub compiler_inputs: Vec<CompilerFileSelection>,
    /// Directory of the vendor firmware blobs the platform packs (e.g. AMD
    /// PSP firmware; see `fbuild blobs`).
    #[arg(long, conflicts_with = "donor")]
    pub blobs: Option<String>,
    /// Vendor flash image, or the vendor's update ZIP holding one, to take
    /// those blobs from, as `fbuild blobs` extracts them (into
    /// target/fstart-blobs/<board>/).
    #[arg(long)]
    pub donor: Option<String>,
    /// SMBIOS Type 0 release date in MM/DD/YYYY form.
    #[arg(long, value_parser = parse_smbios_date, default_value_t = current_smbios_date())]
    pub smbios_date: String,
    /// Physical address at which the bzImage protected-mode payload is loaded.
    #[arg(long, value_parser = parse_u64)]
    pub linux_kernel_load_addr: Option<u64>,
    /// Command line passed by the direct x86 Linux launcher.
    #[arg(long)]
    pub linux_bootargs: Option<String>,
    /// Dump BSP MTRRs and control registers immediately before Linux handoff.
    #[arg(long, default_value_t = false)]
    pub linux_print_mtrrs: bool,
    /// Log messages above this level are compiled out of every stage, and
    /// it becomes their default runtime level. Default: all compiled in,
    /// `info` at runtime.
    #[arg(long, value_enum, env = "FSTART_LOG_LEVEL")]
    pub log_level: Option<LogLevel>,
    /// Compile in a debug facility the platform offers; repeatable. Off by
    /// default: release images carry none of them.
    #[arg(long = "debug", value_enum)]
    pub debug: Vec<DebugOption>,
    /// Platform-owned build option, as NAME=VALUE; repeatable. The names
    /// are the selected platform's: an unknown one is rejected with the
    /// list the platform takes. The dedicated flags above feed the
    /// well-known ones.
    #[arg(long = "option", value_parser = parse_payload_file)]
    pub plan_options: Vec<(String, String)>,
}

/// Image assembly options accepted only by subcommands that pack an image.
#[derive(Debug, Clone, Default, Args)]
pub struct AssembleArgs {
    /// External file for an input the board's plan declares, as
    /// NAME=PATH; repeatable. `--kernel`, `--firmware` and `--fit` are
    /// aliases for the inputs of those names.
    #[arg(long = "input", value_parser = parse_payload_file)]
    pub inputs: Vec<(String, String)>,
    /// File handed to a coreboot payload, as NAME=PATH; repeatable. The
    /// payload finds it by NAME, e.g. `vgaroms/seavgabios.bin` for SeaBIOS.
    #[arg(long = "payload-file", value_parser = parse_payload_file)]
    pub payload_files: Vec<(String, String)>,
    #[command(flatten)]
    pub release: ReleaseArgs,
    /// A firmware option the image's settings store starts with, as
    /// KEY=VALUE; repeatable. KEY is one of the options the build offers
    /// (`fbuild options`), VALUE one of its values: a number, `true` or
    /// `false`, or a choice's label. The board's settings menu changes it
    /// as any other.
    #[arg(long = "setting", value_parser = parse_setting)]
    pub settings: Vec<(String, String)>,
    #[command(flatten)]
    pub secure_boot: SecureBootArgs,
}

/// Signing and release inputs shared by native and compiler-free assembly.
#[derive(Debug, Clone, Default, Args)]
pub struct ReleaseArgs {
    /// Persistent ECDSA P-384 PKCS#8 private key (PEM or DER), e.g. from
    /// `openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-384`.
    /// Unversioned builds default to a throwaway key.
    #[arg(long)]
    pub signing_key: Option<PathBuf>,
    /// Sign a padded, unmarked update for either writable slot.
    #[arg(long, requires = "signing_key")]
    pub fw_version: Option<core::num::NonZeroU32>,
    /// Anti-rollback version of the signed slot, independent of the release.
    #[arg(long, requires = "fw_version")]
    pub security_version: Option<u64>,
    /// Also wrap the slot in a CrabEFI capsule (default true; --capsule=false for raw only).
    #[arg(long, requires = "fw_version", num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    pub capsule: Option<bool>,
    /// Build only an update, checked against this installed ROM or deployment JSON.
    #[arg(long, requires = "fw_version")]
    pub deployed: Option<PathBuf>,
}

impl ReleaseArgs {
    fn release(&self) -> Option<Release> {
        self.fw_version.map(|firmware| Release {
            firmware,
            security: self.security_version.unwrap_or_default(),
            capsule: self.capsule.unwrap_or(true),
        })
    }

    /// QEMU and probe-rs need a complete image, never a slot update.
    pub(crate) fn factory(&self) -> Result<ImageMode, String> {
        if self.deployed.is_some() {
            return Err("a field update is not a full flash image".into());
        }
        Ok(ImageMode::Factory(self.release()))
    }

    pub(crate) fn mode(&self) -> Result<ImageMode, String> {
        let Some(path) = &self.deployed else {
            return Ok(ImageMode::Factory(self.release()));
        };
        let release = self
            .release()
            .ok_or("a deployed update requires a firmware version")?;
        let installed = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(ImageMode::Update { installed, release })
    }
}

/// Combined plan and image-assembly options for commands that build and pack
/// an image (`assemble`, `qemu`, `flash`, `test`).
#[derive(Debug, Clone, Default, Args)]
pub struct BuildArgs {
    #[command(flatten)]
    pub plan: PlanArgs,
    #[command(flatten)]
    pub assemble: AssembleArgs,
}

/// Secure Boot of an image's settings store, for a CrabEFI build whose
/// options live in flash.
#[derive(Debug, Clone, Default, Args)]
pub struct SecureBootArgs {
    /// Start the image with Secure Boot `on` or `off`. Without
    /// `--secure-boot-pk` it holds CrabEFI's default keys (Microsoft's):
    /// `off` then changes nothing, CrabEFI enrolls them on first boot.
    #[arg(long = "secure-boot", value_parser = parse_on_off)]
    pub enforce: Option<bool>,
    /// The Platform Key: a certificate (DER or PEM), a signature list
    /// (`.esl`) or a signed one (`.auth`). It replaces the default keys.
    #[arg(long = "secure-boot-pk", requires = "enforce")]
    pub pk: Option<PathBuf>,
    /// A KEK file, as `--secure-boot-pk` takes them; repeatable.
    #[arg(long = "secure-boot-kek", requires = "pk")]
    pub kek: Vec<PathBuf>,
    /// A db file, as `--secure-boot-pk` takes them; repeatable.
    #[arg(long = "secure-boot-db", requires = "pk")]
    pub db: Vec<PathBuf>,
    /// A dbx file, as `--secure-boot-pk` takes them; repeatable.
    #[arg(long = "secure-boot-dbx", requires = "pk")]
    pub dbx: Vec<PathBuf>,
}

impl SecureBootArgs {
    /// Secure Boot as the arguments start it, with the key files read.
    pub fn load(&self) -> Result<Option<fstart_image_build::secure_boot::SecureBoot>, String> {
        use fstart_image_build::secure_boot::{Keys, SecureBoot};
        let Some(enforce) = self.enforce else {
            return Ok(None);
        };
        let read =
            |path: &PathBuf| std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()));
        let all = |paths: &[PathBuf]| paths.iter().map(read).collect::<Result<Vec<_>, _>>();
        let keys = match &self.pk {
            None => None,
            Some(pk) => Some(Keys {
                pk: read(pk)?,
                kek: all(&self.kek)?,
                db: all(&self.db)?,
                dbx: all(&self.dbx)?,
            }),
        };
        Ok(Some(SecureBoot { enforce, keys }))
    }
}

impl Default for PlanArgs {
    fn default() -> Self {
        Self {
            layout: Layout::Plain,
            compiler_inputs: Vec::new(),
            blobs: None,
            donor: None,
            smbios_date: current_smbios_date(),
            linux_kernel_load_addr: None,
            linux_bootargs: None,
            linux_print_mtrrs: false,
            log_level: None,
            debug: Vec::new(),
            plan_options: Vec::new(),
        }
    }
}

impl PlanArgs {
    pub fn selection(&self, payload: Option<PayloadChoice>) -> BuildSelection {
        use fstart_image_build::plan::options as opt;
        let mut selection = BuildSelection {
            layout: self.layout.into(),
            payload: payload.map(|choice| choice.as_str().to_owned()),
            compiler_files: self.compiler_inputs.clone(),
            options: self.plan_options.iter().cloned().collect(),
            manifests: Default::default(),
            smbios_release_date: Some(self.smbios_date.clone()),
            log_level: self.log_level.map(|level| level.as_str().to_owned()),
            debug: self
                .debug
                .iter()
                .map(|option| option.as_str().to_owned())
                .collect(),
        };
        // The dedicated flags feed their well-known option names; they
        // win over a generic `--option` of the same name.
        for (name, value) in [
            (opt::BLOBS, &self.blobs),
            (opt::DONOR, &self.donor),
            (opt::X86_LINUX_BOOTARGS, &self.linux_bootargs),
        ] {
            if let Some(value) = value {
                selection.set_option(name, value.clone());
            }
        }
        if let Some(value) = self.linux_kernel_load_addr {
            selection.set_option(opt::X86_LINUX_KERNEL_LOAD_ADDR, format!("{value:#x}"));
        }
        if self.linux_print_mtrrs {
            selection.set_option(opt::X86_LINUX_PRINT_MTRRS, "true");
        }
        selection
    }
}

fn current_smbios_date() -> String {
    let timestamp = std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
        });
    let (year, month, day) = civil_from_days((timestamp / 86_400) as i64);
    format!("{month:02}/{day:02}/{year:04}")
}

// Howard Hinnant's civil-from-days transform, with day zero at 1970-01-01.
fn civil_from_days(days_since_epoch: i64) -> (i32, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    (year as i32, month as u32, day as u32)
}

fn parse_smbios_date(value: &str) -> Result<String, String> {
    let mut fields = value.split('/');
    let month = fields
        .next()
        .and_then(|value| value.parse::<u8>().ok())
        .ok_or("SMBIOS date must use MM/DD/YYYY")?;
    let day = fields
        .next()
        .and_then(|value| value.parse::<u8>().ok())
        .ok_or("SMBIOS date must use MM/DD/YYYY")?;
    let year = fields
        .next()
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or("SMBIOS date must use MM/DD/YYYY")?;
    if fields.next().is_some() || value.len() != 10 || !(1..=12).contains(&month) {
        return Err("SMBIOS date must use MM/DD/YYYY".into());
    }
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if day == 0 || day > days {
        return Err("SMBIOS date is not a valid calendar date".into());
    }
    Ok(value.to_owned())
}

fn parse_payload_file(value: &str) -> Result<(String, String), String> {
    match value.split_once('=') {
        Some((name, path)) if !name.is_empty() && !path.is_empty() => {
            Ok((name.to_owned(), path.to_owned()))
        }
        _ => Err("payload file must be NAME=PATH".into()),
    }
}

/// What a new image's settings store starts with: `settings` and Secure
/// Boot as the arguments give them.
pub fn store_settings(
    settings: &[(String, String)],
    secure_boot: &SecureBootArgs,
) -> Result<fstart_image_build::options::Settings, String> {
    Ok(fstart_image_build::options::Settings {
        options: settings.to_vec(),
        secure_boot: secure_boot.load()?,
    })
}

fn parse_on_off(value: &str) -> Result<bool, String> {
    match value {
        "on" | "true" => Ok(true),
        "off" | "false" => Ok(false),
        _ => Err("Secure Boot is `on` or `off`".into()),
    }
}

pub fn parse_setting(value: &str) -> Result<(String, String), String> {
    match value.split_once('=') {
        Some((key, value)) if !key.is_empty() && !value.is_empty() => {
            Ok((key.to_owned(), value.to_owned()))
        }
        _ => Err("setting must be KEY=VALUE".into()),
    }
}

fn parse_u64(value: &str) -> Result<u64, String> {
    let value = value.replace('_', "");
    if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).map_err(|error| error.to_string())
    } else {
        value
            .parse()
            .map_err(|error: std::num::ParseIntError| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiler_input_cli_preserves_paths_and_keeps_duplicate_requests_visible() {
        #[derive(clap::Parser)]
        struct InputCli {
            #[command(flatten)]
            options: PlanArgs,
        }
        use clap::Parser;
        let cli = InputCli::try_parse_from([
            "inputs",
            "--compiler-input",
            "FSTART_BYTES=a path/file=1.bin",
            "--donor",
            "vendor.rom",
        ])
        .unwrap();
        let selected = cli.options.selection(None);
        selected.validate_compiler_files().unwrap();
        assert_eq!(selected.compiler_files[0].path, "a path/file=1.bin");
        assert_eq!(
            selected.option(fstart_image_build::plan::options::DONOR),
            Some("vendor.rom")
        );
        let duplicates = InputCli::try_parse_from([
            "inputs",
            "--compiler-input",
            "FILE=a",
            "--compiler-input",
            "FILE=b",
        ])
        .unwrap();
        assert!(
            duplicates
                .options
                .selection(None)
                .validate_compiler_files()
                .is_err()
        );
        assert!(
            InputCli::try_parse_from(["inputs", "--compiler-input", "RUSTFLAGS=file"]).is_err()
        );
    }

    #[test]
    fn secure_boot_arguments_parse_and_keys_need_a_state() {
        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            options: AssembleArgs,
        }
        use clap::Parser;
        let args = [
            "assemble",
            "--secure-boot",
            "off",
            "--secure-boot-pk",
            "pk.crt",
            "--secure-boot-db",
            "a.pem",
            "--secure-boot-db",
            "b.esl",
        ];
        let cli = Cli::try_parse_from(args).unwrap();
        let secure_boot = &cli.options.secure_boot;
        assert_eq!(secure_boot.enforce, Some(false));
        assert_eq!(
            secure_boot.pk.as_deref(),
            Some(std::path::Path::new("pk.crt"))
        );
        assert_eq!(secure_boot.db.len(), 2);
        // Keys without a state, a KEK without a PK, and other states fail.
        for bad in [
            &["assemble", "--secure-boot-pk", "pk.crt"][..],
            &[
                "assemble",
                "--secure-boot",
                "on",
                "--secure-boot-kek",
                "kek.crt",
            ],
            &["assemble", "--secure-boot", "maybe"],
        ] {
            assert!(Cli::try_parse_from(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            Cli::try_parse_from(["assemble"])
                .unwrap()
                .options
                .secure_boot
                .load(),
            Ok(None)
        );
    }

    #[test]
    fn civil_dates_cover_epoch_and_leap_day() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
    }

    #[test]
    fn smbios_date_parser_rejects_non_calendar_dates() {
        assert!(parse_smbios_date("02/29/2024").is_ok());
        assert!(parse_smbios_date("02/29/2025").is_err());
        assert!(parse_smbios_date("2025-02-28").is_err());
    }
}
