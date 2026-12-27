// SPDX-License-Identifier: MIT OR Apache-2.0
//! The host build plan of every AMD board: fbuild's plan runner hands a
//! board's [`Host`] data and the JSON [`BuildSelection`] to [`resolve`],
//! which answers with the [`BuildPlan`].
//!
//! One stage, the BIOS reset image the PSP copies, runs from the reset
//! vector to the payload; it is linked for the SoC's [`Layout`] through the
//! shared AMD reset entry. A second unit, `smm`, builds the board crate's
//! library with its SMM handler (bound by the board's `smm_bin!`) into a
//! position-independent SMM image with one entry stub per CPU the board
//! allows; the stage embeds it through `FSTART_SMM_IMAGE` and its build
//! script checks that it fits TSEG. The payload and its manifest go into
//! the FFS in the layout's window.
//!
//! What the flash image is made of is the SoC's image kind ([`Image`]):
//! one 16 MiB image with the PSP firmware of one SoC ([`single`]), the
//! SP3 flash with a half per generation ([`dual`]), or a vendor image's
//! PSP firmware kept as it is ([`vendor`]).
extern crate std;

pub mod dual;
mod paired;
pub mod single;
pub mod vendor;

use crate::HostOptions;
use crate::board::Board;
use crate::layout::{Layout, Region};
use fstart_core::board::MicrocodeConfig;
use fstart_core::{
    BoardBuildPolicy, FirmwareImageConfig, FirmwareImagePolicy, MemoryRegion, MonolithicConfig,
    PayloadConfig, Platform, StageBuildConfig, StageLayout, hstr,
};
use fstart_image_build::amd::halved_flash::FlashSlots;
use fstart_image_build::build_plan::{
    BootImageFormat, BuildPlan, CompilationUnit, FfsAssembly, InputFile, SmmRelocation, SmmUnit,
    StageUnit, UnitOutput,
};
use fstart_image_build::plan::{
    BuildSelection, HostPlan, PlanError, ResolvedPlan, X86LinuxOptions,
};
use fstart_image_build::smm_image::ImageOptions;
use std::collections::BTreeMap;
use std::string::{String, ToString};
use std::{format, vec};

/// The firmware unit (and FFS file) name of the stage, which the PSP
/// copies to DRAM as the BIOS reset image.
pub const STAGE_UNIT: &str = "stage";
/// Platform feature that bundles the stage runtime.
pub const STAGE_FEATURE: &str = "bundle";
/// The SMM image unit; packed into FFS as `smm.bin`.
pub const SMM_UNIT: &str = "smm";
/// Platform features of the SMM unit: the handler and its binding macro
/// with the SMM panic handler.
pub const SMM_FEATURES: [&str; 2] = ["smm", "bundle-smm"];
/// Per-thread SMM stack: the linked handler's deepest static call path
/// (it has no indirect calls) needs about 1 KiB; 128 threads take 1 MiB of
/// the 8 MiB TSEG.
pub const SMM_STACK_SIZE: u32 = 0x2000;

/// What a board's host build is made of.
pub struct Host {
    /// Shown in errors.
    pub name: &'static str,
    pub layout: Layout,
    /// Logical CPU ceiling of the board (all sockets): sizes the AP stacks
    /// and the SMM image.
    pub max_cpus: u16,
    pub tseg_size: u64,
    /// Debug builds don't fit the image.
    pub release_only: bool,
    /// The graphical UEFI payload drives the board's I2C input devices
    /// (touchpads, keyboards of a laptop).
    pub i2c_input: bool,
    pub image: Image,
    /// Where the boot reads the stored option values, if the SoC has a
    /// settings store; without one the board's values always boot and the
    /// build lists no options.
    pub option_store: Option<fstart_image_build::options::OptionStore>,
}

/// The v3 synthesis layout of `soc` (Rome, Milan, Genoa, Siena); `None` for
/// v2 SoCs (Picasso, Zeppelin, Naples).
pub(super) const fn v3_layout(
    soc: crate::board::SocId,
) -> Option<fstart_amdfw_format::apcb::build::V3Layout> {
    use crate::board::SocId;
    use fstart_amdfw_format::apcb::build::V3Layout;
    match soc {
        SocId::Rome | SocId::Milan => Some(V3Layout::SP3),
        SocId::Genoa => Some(V3Layout::GENOA),
        SocId::Siena => Some(V3Layout::SIENA),
        SocId::Picasso
        | SocId::Zeppelin
        | SocId::Naples
        | SocId::Turin
        | SocId::Phoenix
        | SocId::Matisse
        | SocId::Vermeer => None,
    }
}

/// Build a board's Rust-declared APCB overlay for `soc` (`Board::apcb_tokens`,
/// `Board::apcb_v2_gpio`, and `Board::apcb_v2_params`).
pub(super) fn board_apcb_overlay<B: Board>(
    soc: crate::board::SocId,
    vendor_apcb: bool,
) -> fstart_image_build::amd::apcb::ApcbOverlay {
    use fstart_image_build::amd::apcb::{ApcbOverlay, ApcbToken, ApcbV2Param};
    let tokens = B::apcb_tokens(soc)
        .iter()
        .map(|t| ApcbToken {
            id: t.id,
            value: t.value,
            kind: t.kind,
        })
        .collect();
    let v2_params = B::apcb_v2_params(soc)
        .iter()
        .map(|p| ApcbV2Param {
            group: p.group,
            entry_type: p.entry_type,
            token: p.token,
            value: p.value,
        })
        .collect();
    ApcbOverlay {
        tokens,
        cxl_regions: vec![],
        v2_gpio_id: B::apcb_v2_gpio(soc),
        v2_params,
        synthesize_v3: if vendor_apcb { None } else { v3_layout(soc) },
    }
}

/// What the flash image is made of.
pub enum Image {
    /// One 16 MiB image with the PSP firmware of one SoC.
    Single(single::Image),
    /// The SP3 flash: a 16 MiB half per generation, packed from blobs.
    Dual(dual::Image),
    /// A vendor image's PSP firmware, kept byte for byte.
    Vendor(vendor::Image),
}

/// The payload a build selects (`--payload`, default halt).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Payload {
    Halt,
    /// Direct x86 Linux (bzImage from `--kernel`, stored in the FFS).
    Linux,
    /// CrabEFI linked into the stage unit.
    Uefi,
    /// CrabEFI's graphical boot manager.
    UefiUi,
    /// CrabEFI without the graphical boot manager.
    UefiBasic,
}

impl Payload {
    pub fn select(selection: &BuildSelection, linux: &X86LinuxOptions) -> Result<Self, PlanError> {
        let payload = match selection.payload.as_deref() {
            None | Some("halt") => Self::Halt,
            Some("linux") => Self::Linux,
            Some("uefi") => Self::Uefi,
            Some("uefi-ui") => Self::UefiUi,
            Some("uefi-basic") => Self::UefiBasic,
            Some(other) => {
                return Err(PlanError::unsupported_payload(format!(
                    "AMD payloads are halt, linux, uefi, uefi-ui and uefi-basic, not {other}"
                )));
            }
        };
        if linux.any() && payload != Self::Linux {
            return Err("x86 Linux options require '--payload linux'".into());
        }
        Ok(payload)
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Halt => "halt",
            Self::Linux => "linux",
            Self::Uefi => "uefi",
            Self::UefiUi => "uefi-ui",
            Self::UefiBasic => "uefi-basic",
        }
    }

    /// Whether the payload keeps Secure Boot in the settings store: CrabEFI's
    /// full profile (`payload-uefi`), not the basic one.
    pub const fn secure_boot(self) -> bool {
        matches!(self, Self::Uefi | Self::UefiUi)
    }

    /// The platform feature the stage unit needs for this payload.
    pub const fn feature(self, i2c_input: bool) -> Option<&'static str> {
        match self {
            Self::Halt => None,
            Self::Linux => Some("payload-linux"),
            Self::Uefi => Some("payload-uefi"),
            Self::UefiUi if i2c_input => Some("payload-uefi-ui"),
            Self::UefiUi => Some("payload-uefi-ui-core"),
            Self::UefiBasic => Some("payload-uefi-basic"),
        }
    }

    fn config(self, linux: &X86LinuxOptions) -> Result<Option<PayloadConfig>, String> {
        use fstart_core::payload_manifest::{
            X86_LINUX_DEFAULT_KERNEL_LOAD_ADDR, X86_LINUX_DEFAULT_ZERO_PAGE_ADDR,
        };
        Ok(match self {
            Self::Halt => None,
            Self::Uefi | Self::UefiUi | Self::UefiBasic => {
                Some(fstart_core::x86_uefi_payload(crate::compression::PAYLOAD))
            }
            Self::Linux => Some(
                fstart_core::x86_linux_payload(
                    linux
                        .kernel_load_addr
                        .unwrap_or(X86_LINUX_DEFAULT_KERNEL_LOAD_ADDR),
                    X86_LINUX_DEFAULT_ZERO_PAGE_ADDR,
                    linux.bootargs.as_deref().unwrap_or_default(),
                    linux.print_mtrrs,
                    crate::compression::PAYLOAD,
                )
                .map_err(ToString::to_string)?,
            ),
        })
    }
}

/// The SMM image unit: the board library with its handler, linked position
/// independent (the installer copies it to the top of TSEG) with one entry
/// stub per CPU the board allows.
fn smm_unit(max_cpus: u16) -> CompilationUnit {
    // PIE, not static: the handler takes the address of its SMRAM statics
    // (P2C/C2P pages) and the drivers use jump tables, which static code
    // addresses absolutely (`R_X86_64_32S`); PIE code reaches them
    // RIP-relative, and PLT calls (`-Zplt=yes`, also for `memcpy`) link to
    // direct ones. The image builder still rejects any load-base-dependent
    // reference.
    SmmUnit {
        name: SMM_UNIT.into(),
        platform: Platform::X86_64,
        features: SMM_FEATURES.map(String::from).to_vec(),
        relocation: SmmRelocation::Pie,
        // No console in SMM: the log macros compile out (and with them
        // their formatting panics, which the image builder rejects).
        environment_values: BTreeMap::from([("FSTART_LOG_LEVEL".into(), "off".into())]),
        image: ImageOptions {
            entry_count: max_cpus,
            stack_size: SMM_STACK_SIZE,
            coreboot_module_args: false,
            coreboot_header: false,
        },
    }
    .into()
}

/// The reset image with the board's SMM unit and optional payload.
fn stage_unit(host: &Host, payload: Payload) -> Result<CompilationUnit, String> {
    let mut stage = linked_stage(STAGE_UNIT, &host.layout)?;
    stage.release_only = host.release_only;
    stage
        .features
        .extend(payload.feature(host.i2c_input).map(String::from));
    Ok(stage)
}

/// Link the shared AMD reset entry and the board's stage in DRAM below 4 GiB.
fn linked_stage(name: &str, layout: &Layout) -> Result<CompilationUnit, String> {
    let mut stage = CompilationUnit::from(StageUnit {
        name: name.into(),
        platform: Platform::X86_64,
        features: vec![STAGE_FEATURE.into()],
        codegen: &[
            "-Crelocation-model=static",
            "-Ccode-model=small",
            "-Clink-arg=-no-pie",
            "-Cno-redzone=yes",
            "-Zplt=yes",
        ],
        linker_script: layout.linker_script()?,
        output: UnitOutput::Executable {
            expectations: layout.expectations()?,
            load_address: layout.image.base,
            flat_capacity: layout.image.size,
        },
    });
    stage.release_only = true;
    Ok(stage)
}

/// The FFS of the payload in the layout's window. An `external` stage is
/// only in the PSP's reset image; otherwise the FFS holds a copy of it as
/// well (the dual-half composer copies the unit's trust policy from it).
fn ffs(
    host: &Host,
    window: Region,
    payload: Payload,
    config: Option<PayloadConfig>,
    microcode: Option<MicrocodeConfig>,
    external: bool,
) -> FfsAssembly {
    ffs_for_layout(
        &host.layout,
        host.max_cpus,
        host.tseg_size,
        window,
        payload,
        config,
        microcode,
        external,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "the layout inputs of one FFS assembly"
)]
pub(super) fn ffs_for_layout(
    layout: &Layout,
    max_cpus: u16,
    tseg_size: u64,
    window: Region,
    payload: Payload,
    config: Option<PayloadConfig>,
    microcode: Option<MicrocodeConfig>,
    external: bool,
) -> FfsAssembly {
    let region = |name: &str, span: Region, kind| MemoryRegion {
        name: hstr(name),
        base: span.base,
        size: span.size,
        kind,
    };
    FfsAssembly {
        platform: Platform::X86_64,
        memory: vec![
            region("flash", layout.flash, fstart_core::RegionKind::Rom),
            region("early", layout.early, fstart_core::RegionKind::Ram),
        ],
        flash: None,
        bootstrap: vec![],
        stages: StageLayout::Monolithic(MonolithicConfig {
            build: StageBuildConfig {
                firmware_image: Some(FirmwareImageConfig::default()),
                verify_firmware: true,
                payload: payload != Payload::Halt,
                pci: true,
                acpi: true,
                ..Default::default()
            },
            load_addr: layout.image.base,
            data_addr: Some(layout.data.base),
            stack_size: layout.stack.size as u32,
            heap_size: Some(layout.heap.size as u32),
            external,
        }),
        security: fstart_core::default_security_config(),
        payload: config,
        microcode,
        data_assets: vec![],
        file_assets: vec![],
        stage_compression: None,
        slot_stages: vec![],
        file_alignments: vec![],
        smm: Some(fstart_image_build::build_plan::SmmFfsImage {
            unit: SMM_UNIT.into(),
            amd_tseg_check: Some(fstart_image_build::build_plan::AmdTsegCheck {
                tseg_size,
                max_cpus,
            }),
        }),
        full_flash_image: false,
        boot_image_format: BootImageFormat::None,
        boot_hart_id: 0,
        build: BoardBuildPolicy {
            firmware_image: FirmwareImagePolicy::memory_mapped(window.base, window.size),
            ..Default::default()
        },
    }
}

/// RO's FFS in a slot layout: microcode, the SMM image and the video BIOS. The
/// PSP has RO's stage, so only a slot's FFS holds one.
const RO_FFS_SIZE: u32 = 0x4_0000;

/// How much of the flash RO's FFS takes in a slot layout: a slot's share if it
/// holds a payload file.
pub(super) fn ro_size(ffs: &FfsAssembly) -> Option<u32> {
    use fstart_core::PayloadKind;
    let embedded = !matches!(
        ffs.payload.as_ref().map(|payload| &payload.kind),
        None | Some(PayloadKind::UefiPayload)
    );
    (!embedded).then_some(RO_FFS_SIZE)
}

/// Split the FFS window of `layout` for the `--option layout=` of the build,
/// and give the slots of `ffs` the compressed `stages`, each a mainstage at
/// its address.
pub(super) fn slots(
    layout: &Layout,
    option: Option<&str>,
    ffs: Option<&mut FfsAssembly>,
    stages: &[&str],
) -> Result<Option<FlashSlots>, String> {
    use fstart_image_build::x86_flash::SlotLayoutKind;
    let kind = SlotLayoutKind::from_option(option)?;
    let (Some(window), Some(ffs)) = (layout.ffs, ffs) else {
        return match kind {
            SlotLayoutKind::Plain => Ok(None),
            _ => Err("a slot layout needs an FFS in the flash".into()),
        };
    };
    let offset = (window.base - layout.flash.base) as u32;
    let slots = FlashSlots::split(offset, window.size as u32, kind, ro_size(ffs))?;
    if let Some(slots) = slots {
        if layout.slots.is_none() {
            return Err("the SoC has no RAM laid out for slots".into());
        }
        let base = layout.flash.base + u64::from(slots.ro_offset);
        ffs.build.firmware_image = FirmwareImagePolicy::memory_mapped(base, window.end() - base);
        ffs.stage_compression = Some(crate::compression::STAGE);
        ffs.slot_stages = stages.iter().map(ToString::to_string).collect();
    }
    Ok(slots)
}

/// The build plan of the board `host` describes, with the build's
/// `options`.
pub fn resolve(
    host: &Host,
    selection: &BuildSelection,
    options: &HostOptions,
) -> Result<BuildPlan, PlanError> {
    resolve_with_apcb(host, selection, options, |_| Default::default())
}

fn resolve_with_apcb(
    host: &Host,
    selection: &BuildSelection,
    options: &HostOptions,
    board_apcb: impl Fn(crate::board::SocId) -> fstart_image_build::amd::apcb::ApcbOverlay,
) -> Result<BuildPlan, PlanError> {
    selection.reject_debug()?;
    selection.validate_compiler_files()?;
    if !selection.compiler_files.is_empty() {
        return Err(format!("{} takes no compiler inputs", host.name).into());
    }
    if host.max_cpus == 0 {
        return Err("CPU population must be nonzero".into());
    }
    let payload = Payload::select(selection, &options.x86_linux)?;
    let config = payload.config(&options.x86_linux)?;
    let window = host.layout.ffs;
    // The kernel is the one file a caller supplies (`--kernel`); the
    // assembler enforces what actually fits next to the other files.
    let inputs = match window {
        Some(window) if payload == Payload::Linux => vec![InputFile {
            name: "kernel".into(),
            default: None,
            capacity: window.size,
        }],
        _ => vec![],
    };
    let images = {
        let ffs = |microcode, external| {
            window.map(|window| ffs(host, window, payload, config, microcode, external))
        };
        match &host.image {
            Image::Single(image) => image.images(host, selection, options, &board_apcb, ffs)?,
            Image::Dual(image) => image.images(host, selection, options, &board_apcb, ffs)?,
            Image::Vendor(image) => image.images(host, selection, options, ffs)?,
        }
    };
    let plan = BuildPlan {
        payload: payload.name().into(),
        platform: Platform::X86_64,
        stages: vec![STAGE_UNIT.into()],
        inputs,
        images,
        run: None,
        options: Default::default(),
        units: vec![smm_unit(host.max_cpus), stage_unit(host, payload)?],
    };
    plan.validate()?;
    plan.validate_compiler_selections(selection)?;
    Ok(plan)
}

/// The host data of board `B`: its SoC's image, or the SP3 flash with a
/// half per SoC it lists.
pub fn host<B: Board>() -> Result<Host, String> {
    use crate::board::SocId;
    Ok(match B::SOCS {
        [SocId::Picasso] => crate::noncar::host::host::<crate::picasso::Picasso>(B::MAX_CPUS),
        [SocId::Zeppelin] => crate::noncar::host::host::<crate::zeppelin::Zeppelin>(B::MAX_CPUS),
        socs if !socs.is_empty() && socs.iter().all(|soc| soc.sp3()) => {
            crate::sp3::host::host::<B>()
        }
        socs if !socs.is_empty() && socs.iter().all(|soc| soc.am4()) => {
            crate::am4::host(B::MAX_CPUS)
        }
        [SocId::Genoa] => crate::rs::host::host::<crate::genoa::Stones>(B::MAX_CPUS),
        [SocId::Siena] => crate::rs::host::host::<crate::siena::Dense>(B::MAX_CPUS),
        [SocId::Turin] => {
            let half = crate::turin::SINGLE_HALF;
            Host {
                name: "turin",
                layout: half.layout,
                max_cpus: B::MAX_CPUS,
                tseg_size: crate::turin::TSEG_SIZE.into(),
                release_only: true,
                i2c_input: false,
                image: Image::Single(single::Image {
                    soc: "turin",
                    bios_directory: fstart_amdfw_format::efs::BiosDirectorySlot::Family19h,
                    apob_destination: half.apob.base,
                    source: single::Source {
                        reset_offset: Some(
                            (half.layout.flash.size - half.layout.image.size) as u32,
                        ),
                        psp: Default::default(),
                    },
                }),
                option_store: None,
            }
        }
        [SocId::Phoenix] => crate::phoenix::host(
            B::MAX_CPUS,
            B::PHOENIX.ok_or("missing Phoenix board configuration")?,
        ),
        _ => {
            return Err(format!(
                "{} carries SoCs one image cannot: one of Picasso, Zeppelin, Genoa, Siena, Turin and Phoenix, the SP3 SoCs, or the AM4 SoCs",
                B::NAME
            ));
        }
    })
}

/// The build plan of board `B` with the build's `options`.
pub fn resolve_board<B: Board>(
    selection: &BuildSelection,
    options: &HostOptions,
) -> Result<BuildPlan, PlanError> {
    if let Some(halves) = B::SP5_HALVES {
        return paired::resolve::<B>(halves, selection, options);
    }
    let host = host::<B>()?;
    let mut plan = resolve_with_apcb(&host, selection, options, |soc| {
        board_apcb_overlay::<B>(soc, options.vendor_apcb)
    })?;
    plan.options = self::options::<B>(&host, selection.log_level.as_deref())?;
    use fstart_image_build::options::OptionStore;
    plan.options.secure_boot = matches!(plan.options.store, Some(OptionStore::Varstore { .. }))
        && Payload::select(selection, &options.x86_linux)?.secure_boot();
    Ok(plan)
}

/// The options a build of `B` at `log_level` offers, kept in the host's
/// settings store: the console level it starts at, then the board's sets
/// ([`Board::OPTION_SETS`]), in the order the boot resolves them.
pub fn options<B: Board>(
    host: &Host,
    log_level: Option<&str>,
) -> Result<fstart_image_build::options::Options, String> {
    let Some(store) = host.option_store else {
        return Ok(Default::default());
    };
    let level = fstart_log::start_level(log_level.map(fstart_log::parse_verbosity));
    fstart_image_build::options::collect(Some(store), |each| {
        fstart_options::describe(&fstart_log::option::KNOBS, &level, each);
        for set in B::OPTION_SETS {
            set.describe(each);
        }
    })
}

/// Every board's plan generator, which fbuild's plan runner calls: the
/// board's SoCs pick the image kind ([`host`]).
pub struct Plan<B>(core::marker::PhantomData<B>);

impl<B: Board> HostPlan<B> for Plan<B> {
    type Options = HostOptions;

    fn resolve(
        selection: BuildSelection,
        options: Self::Options,
    ) -> Result<ResolvedPlan, PlanError> {
        resolve_board::<B>(&selection, &options)
    }
}

impl<B: Board> fstart_image_build::acpi::HostAcpi<B> for Plan<B> {
    fn acpi_baselines(base: u64) -> Result<fstart_image_build::acpi::AcpiOutcome, String> {
        let images = crate::acpi::baseline::baselines::<B>(base)?;
        Ok(fstart_image_build::acpi::AcpiOutcome::Images { images })
    }
}

/// `path` as a microcode path of the FFS's microcode table.
fn bounded<const N: usize>(path: &str) -> Result<heapless::String<N>, String> {
    path.try_into()
        .map_err(|_| format!("microcode path {path} is too long"))
}
