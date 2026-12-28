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
//! a 16 MiB half with the PSP firmware of each SoC ([`packed`]), the
//! SP3 flash with a half per generation ([`dual`]), or a vendor image's
//! PSP firmware kept as it is ([`vendor`]). A flash whose halves place their
//! reset images apart has a stage per half.
extern crate std;

pub mod dual;
pub mod packed;
pub mod vendor;

use crate::HostOptions;
use crate::board::Board;
use crate::layout::{Layout, Region};
use fstart_core::board::MicrocodeConfig;
use fstart_core::{
    BoardBuildPolicy, FirmwareImageConfig, FirmwareImagePolicy, MemoryRegion, MonolithicConfig,
    PayloadConfig, Platform, StageBuildConfig, StageLayout, hstr,
};
use fstart_image_build::build_plan::{
    BootImageFormat, BuildPlan, CompilationUnit, FfsAssembly, InputFile, SmmRelocation, SmmUnit,
    StageUnit, UnitOutput,
};
use fstart_image_build::plan::{
    BuildSelection, HostPlan, PlanError, ResolvedPlan, X86LinuxOptions,
};
use fstart_image_build::smm_image::ImageOptions;
use fstart_image_build::x86_payload::X86Payload;
use std::collections::BTreeMap;
use std::string::String;
use std::{format, vec, vec::Vec};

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
    /// A 16 MiB half with the PSP firmware of each SoC, lower half first.
    Packed(Vec<packed::Half>),
    /// The SP3 flash: a 16 MiB half per generation, packed from blobs.
    Dual(dual::Image),
    /// A vendor image's PSP firmware, kept byte for byte.
    Vendor(vendor::Image),
}

impl Host {
    /// The layout the FFS is built for: that of the flash's first half.
    pub fn layout(&self) -> &Layout {
        match &self.image {
            Image::Packed(halves) => &halves[0].layout,
            Image::Dual(image) => &image.layout,
            Image::Vendor(image) => &image.layout,
        }
    }

    /// The stage units, each with the layout it is linked for.
    fn stages(&self) -> Vec<(&str, &Layout)> {
        match &self.image {
            Image::Packed(halves) => (halves.iter())
                .map(|half| (half.stage.as_str(), &half.layout))
                .collect(),
            _ => vec![(STAGE_UNIT, self.layout())],
        }
    }
}

/// The payload a build selects, of those the AMD boards take.
pub(super) fn select_payload(
    selection: &BuildSelection,
    linux: &X86LinuxOptions,
) -> Result<X86Payload, PlanError> {
    use X86Payload::{Crabios, Halt, Linux, Uefi, UefiBasic, UefiUi};
    let supported = [Halt, Linux, Uefi, UefiUi, UefiBasic, Crabios];
    X86Payload::select(selection, linux, "AMD", &supported)
}

/// The platform feature the stage unit needs for `payload`: the graphical
/// boot manager links the I2C input devices only where a board has them.
pub(super) fn payload_feature(payload: X86Payload, i2c_input: bool) -> Option<&'static str> {
    match payload {
        X86Payload::UefiUi if !i2c_input => Some("payload-uefi-ui-core"),
        payload => payload.feature(),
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

/// A reset image with the board's SMM unit and optional payload.
fn stage_unit(
    host: &Host,
    (name, layout): (&str, &Layout),
    payload: X86Payload,
) -> Result<CompilationUnit, String> {
    let mut stage = linked_stage(name, layout)?;
    stage.release_only = host.release_only;
    stage
        .features
        .extend(payload_feature(payload, host.i2c_input).map(String::from));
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
    payload: X86Payload,
    config: Option<PayloadConfig>,
    microcode: Option<MicrocodeConfig>,
    external: bool,
) -> FfsAssembly {
    let layout = host.layout();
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
                payload: payload != X86Payload::Halt,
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
        file_alignments: vec![],
        smm: Some(fstart_image_build::build_plan::SmmFfsImage {
            unit: SMM_UNIT.into(),
            amd_tseg_check: Some(fstart_image_build::build_plan::AmdTsegCheck {
                tseg_size: host.tseg_size,
                max_cpus: host.max_cpus,
            }),
        }),
        fsp: None,
        full_flash_image: false,
        boot_image_format: BootImageFormat::None,
        boot_hart_id: 0,
        build: BoardBuildPolicy {
            firmware_image: FirmwareImagePolicy::memory_mapped(window.base, window.size),
            ..Default::default()
        },
    }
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
    let payload = select_payload(selection, &options.x86_linux)?;
    let config = payload.config(&options.x86_linux, crate::compression::PAYLOAD)?;
    let window = host.layout().ffs;
    // The kernel is the one file a caller supplies (`--kernel`); the
    // assembler enforces what actually fits next to the other files.
    let inputs = match window {
        Some(window) if payload == X86Payload::Linux => vec![InputFile {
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
            Image::Packed(halves) => {
                packed::images(halves, host, selection, options, &board_apcb, ffs)?
            }
            Image::Dual(image) => image.images(host, selection, options, &board_apcb, ffs)?,
            Image::Vendor(image) => image.images(host, selection, options, ffs)?,
        }
    };
    let stages = host.stages();
    let mut units = vec![smm_unit(host.max_cpus)];
    for &stage in &stages {
        units.push(stage_unit(host, stage, payload)?);
    }
    let plan = BuildPlan {
        payload: payload.name().into(),
        platform: Platform::X86_64,
        stages: stages.into_iter().map(|(name, _)| name.into()).collect(),
        inputs,
        images,
        run: None,
        options: Default::default(),
        units,
    };
    plan.validate()?;
    plan.validate_compiler_selections(selection)?;
    Ok(plan)
}

/// The host data of board `B`: its SoC's image, or the SP3 flash with a
/// half per SoC it lists.
pub fn host<B: Board>() -> Result<Host, String> {
    use crate::board::SocId;
    if let Some(halves) = B::SP5_HALVES {
        if B::SOCS != halves.map(|half| half.soc) {
            return Err("invalid SP5 board SoC order".into());
        }
        return Ok(Host {
            name: "sp5",
            max_cpus: B::MAX_CPUS,
            // One SMM image, which must fit the smaller TSEG of the two SoCs.
            tseg_size: crate::rs::TSEG_SIZE.min(crate::turin::TSEG_SIZE).into(),
            release_only: true,
            i2c_input: false,
            image: Image::Packed(
                halves
                    .map(|half| sp5_half(half, format!("stage-{}", half.soc.name())))
                    .into(),
            ),
            option_store: None,
        });
    }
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
        [SocId::Turin] => Host {
            name: "turin",
            max_cpus: B::MAX_CPUS,
            tseg_size: crate::turin::TSEG_SIZE.into(),
            release_only: true,
            i2c_input: false,
            image: Image::Packed(vec![sp5_half(crate::turin::SINGLE_HALF, STAGE_UNIT.into())]),
            option_store: None,
        },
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

/// The image half of an SP5 SoC, whose reset image ends it, run by `stage`.
fn sp5_half(half: crate::sp5::Half, stage: String) -> packed::Half {
    packed::Half {
        soc: half.soc.name(),
        stage,
        layout: half.layout,
        bios_directory: fstart_amdfw_format::efs::BiosDirectorySlot::Family19h,
        apob_destination: half.apob.base,
        source: packed::Source {
            reset_offset: (half.layout.flash.size - half.layout.image.size) as u32,
            psp: Default::default(),
        },
    }
}

/// The build plan of board `B` with the build's `options`.
pub fn resolve_board<B: Board>(
    selection: &BuildSelection,
    options: &HostOptions,
) -> Result<BuildPlan, PlanError> {
    if options.layout.is_some() && !B::SOCS.iter().all(|soc| soc.sp3()) {
        return Err(PlanError::unsupported_option(format!(
            "layout is only supported on SP3 boards, not {}",
            B::NAME
        )));
    }
    let host = host::<B>()?;
    // The vendor's APCBs place the reset images and APOBs of a paired flash.
    let vendor_apcb = options.vendor_apcb || B::SP5_HALVES.is_some();
    let mut plan = resolve_with_apcb(&host, selection, options, |soc| {
        board_apcb_overlay::<B>(soc, vendor_apcb)
    })?;
    plan.options = self::options::<B>(&host, selection.log_level.as_deref())?;
    use fstart_image_build::options::OptionStore;
    // CrabEFI's basic profile keeps no Secure Boot in the settings store.
    plan.options.secure_boot = matches!(plan.options.store, Some(OptionStore::Varstore { .. }))
        && matches!(
            select_payload(selection, &options.x86_linux)?,
            X86Payload::Uefi | X86Payload::UefiUi
        );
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
