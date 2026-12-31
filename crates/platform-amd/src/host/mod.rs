// SPDX-License-Identifier: MIT OR Apache-2.0
extern crate std;

pub mod packed;
mod server;
pub mod vendor;

use crate::HostOptions;
use crate::board::Board;
use crate::layout::{Layout, Region};
use fstart_core::board::MicrocodeConfig;
use fstart_core::{BoardBuildPolicy, FirmwareImagePolicy, PayloadConfig, Platform};
use fstart_image_build::amd::assembly::FfsWindow;
use fstart_image_build::build_plan::{
    BootImageFormat, BuildPlan, CompilationUnit, FfsAssembly, FfsStage, ImageStep, InputFile,
    SmmRelocation, SmmUnit, StageUnit, UnitOutput,
};
use fstart_image_build::plan::{
    BuildSelection, HostPlan, PlanError, ResolvedPlan, X86LinuxOptions,
};
use fstart_image_build::smm_image::ImageOptions;
use fstart_image_build::x86_flash::{SlotBoot, SlotPlan};
use fstart_image_build::x86_payload::X86Payload;
use std::collections::BTreeMap;
use std::string::String;
use std::{format, vec, vec::Vec};

pub const STAGE_UNIT: &str = "stage";
pub const STAGE_FEATURE: &str = "bundle";
pub const SMM_UNIT: &str = "smm";
pub const SMM_FEATURES: [&str; 2] = ["smm", "bundle-smm"];
/// Per-thread SMM stack: deepest static call path is ~1 KiB; 128 threads = 1 MiB.
pub const SMM_STACK_SIZE: u32 = 0x2000;

pub struct Host {
    pub name: &'static str,
    pub max_cpus: u16,
    pub tseg_size: u64,
    pub release_only: bool,
    pub i2c_input: bool,
    pub image: Image,
    pub option_store: Option<fstart_image_build::options::OptionStore>,
}

pub(super) const fn v3_layout(
    soc: crate::board::SocId,
) -> Option<fstart_amdfw_format::apcb::build::V3Layout> {
    soc.apcb_v3_layout()
}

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

pub enum Image {
    Packed(Vec<packed::Half>),
    Vendor(Box<vendor::Image>),
}

impl Host {
    pub fn layout(&self) -> &Layout {
        match &self.image {
            Image::Packed(halves) => &halves[0].layout,
            Image::Vendor(image) => &image.layout,
        }
    }

    fn stages(&self) -> Vec<(&str, &Layout)> {
        let mut stages = match &self.image {
            Image::Packed(halves) => (halves.iter())
                .map(|half| (half.stage.as_str(), &half.layout))
                .collect(),
            Image::Vendor(image) => vec![(STAGE_UNIT, &image.layout)],
        };
        stages.dedup_by_key(|&mut (name, _)| name);
        stages
    }
}

pub(super) fn select_payload(
    selection: &BuildSelection,
    linux: &X86LinuxOptions,
) -> Result<X86Payload, PlanError> {
    use X86Payload::{Crabios, Halt, Linux, Uefi, UefiBasic, UefiUi};
    let supported = [Halt, Linux, Uefi, UefiUi, UefiBasic, Crabios];
    X86Payload::select(selection, linux, "AMD", &supported)
}

pub(super) fn payload_feature(payload: X86Payload, i2c_input: bool) -> Option<&'static str> {
    match payload {
        X86Payload::UefiUi if !i2c_input => Some("payload-uefi-ui-core"),
        payload => payload.feature(),
    }
}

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

fn ffs(
    host: &Host,
    window: Region,
    config: Option<PayloadConfig>,
    microcode: Option<MicrocodeConfig>,
) -> FfsAssembly {
    FfsAssembly {
        platform: Platform::X86_64,
        bootstrap: vec![],
        stages: vec![FfsStage {
            name: STAGE_UNIT.into(),
            load_addr: host.layout().image.base,
            compression: fstart_core::Compression::None,
            external: true,
            xip: false,
            load_next_stage: None,
        }],
        security: fstart_core::default_security_config(),
        payload: config,
        microcode,
        data_assets: vec![],
        file_assets: vec![],
        file_alignments: vec![],
        smm: Some(fstart_image_build::build_plan::SmmFfsImage {
            unit: SMM_UNIT.into(),
            amd_tseg_check: Some(fstart_image_build::build_plan::AmdTsegCheck {
                tseg_size: host.tseg_size,
                max_cpus: host.max_cpus,
            }),
        }),
        fsp: None,
        boot_image_format: BootImageFormat::None,
        build: BoardBuildPolicy {
            firmware_image: FirmwareImagePolicy::memory_mapped(window.base, window.size),
            ..Default::default()
        },
    }
}

fn resolve(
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
    let layout = host.layout();
    let window = layout.ffs.ok_or("missing AMD FFS window")?;
    let firmware = FfsWindow {
        step: ImageStep::FFS.into(),
        offset: (window.base - layout.flash.base) as u32,
        size: window.size as u32,
    };
    let stages = host.stages();
    let slots = options.blobs.as_ref().map(|_| {
        use crate::layout::span;
        let (flash, area) = match &host.image {
            Image::Packed(_) => (layout.flash, window),
            Image::Vendor(image) => (image.flash, image.firmware),
        };
        SlotPlan {
            flash: span(flash),
            area: span(area),
            alignment: 4096,
            boot: SlotBoot::External(
                stages
                    .iter()
                    .map(|&(name, layout)| FfsStage {
                        name: name.into(),
                        load_addr: layout.image.base,
                        compression: crate::compression::STAGE,
                        external: false,
                        xip: false,
                        load_next_stage: None,
                    })
                    .collect(),
            ),
        }
    });
    let inputs = match payload {
        X86Payload::Linux => vec![InputFile {
            name: "kernel".into(),
            default: None,
            capacity: window.size,
        }],
        _ => vec![],
    };
    let images = {
        let ffs = |microcode| ffs(host, window, config, microcode);
        match &host.image {
            Image::Packed(halves) => packed::images(
                halves,
                host,
                selection,
                options,
                &board_apcb,
                &firmware,
                ffs,
            )?,
            Image::Vendor(image) => image.images(host, selection, options, &firmware, ffs)?,
        }
    };
    let mut units = vec![smm_unit(host.max_cpus)];
    for &stage in &stages {
        units.push(stage_unit(host, stage, payload)?);
    }
    let plan = BuildPlan {
        slots,
        payload: payload.name().into(),
        platform: Platform::X86_64,
        stages: stages.into_iter().map(|(name, _)| name.into()).collect(),
        inputs,
        images,
        run: None,
        options: Default::default(),
        units,
    };
    plan.validate_compiler_selections(selection)?;
    plan.place(selection.layout)
}

pub fn host<B: Board>() -> Result<Host, String> {
    use crate::board::SocId;
    Ok(match B::SOCS {
        [SocId::Picasso] => crate::noncar::host::host::<crate::picasso::Picasso>(B::MAX_CPUS),
        [SocId::Zeppelin] => crate::noncar::host::host::<crate::zeppelin::Zeppelin>(B::MAX_CPUS),
        socs if !socs.is_empty()
            && socs
                .iter()
                .all(|&soc| matches!(soc, SocId::Matisse | SocId::Vermeer)) =>
        {
            crate::am4::host(B::MAX_CPUS)
        }
        [SocId::Phoenix] => crate::phoenix::host(
            B::MAX_CPUS,
            B::PHOENIX.ok_or("missing Phoenix board configuration")?,
        ),
        _ => server::host::<B>()?,
    })
}

pub fn resolve_board<B: Board>(
    selection: &BuildSelection,
    options: &HostOptions,
) -> Result<BuildPlan, PlanError> {
    let host = host::<B>()?;
    // The placements are those of the vendor's APCBs.
    let vendor_apcb = options.vendor_apcb || !B::PLACEMENTS.is_empty();
    let mut plan = resolve(&host, selection, options, |soc| {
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

fn bounded<const N: usize>(path: &str) -> Result<heapless::String<N>, String> {
    path.try_into()
        .map_err(|_| format!("microcode path {path} is too long"))
}
