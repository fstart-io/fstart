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
//! one 16 MiB image with the PSP firmware of one SoC ([`single`]), or the
//! SP3 flash with a half per generation ([`dual`]).
extern crate std;

pub mod dual;
mod paired;
pub mod single;

use crate::HostOptions;
use crate::board::Board;
use crate::layout::{Layout, Region};
use fstart_core::board::MicrocodeConfig;
use fstart_core::{
    BoardBuildPolicy, FirmwareImageConfig, FirmwareImagePolicy, MemoryRegion, MonolithicConfig,
    PayloadConfig, Platform, StageBuildConfig, StageLayout, hstr,
};
use fstart_image_build::build_plan::{
    BootImageFormat, BuildPlan, CargoTarget, CompilationUnit, FfsAssembly, FileBinding, InputFile,
    SmmRelocation, SmmUnit, UnitOutput,
};
use fstart_image_build::plan::{
    BuildSelection, HostPlan, PlanError, ResolvedPlan, X86LinuxOptions,
};
use fstart_image_build::smm_image::ImageOptions;
use std::collections::BTreeMap;
use std::string::{String, ToString};
use std::{format, vec};

/// The firmware unit (and FFS file) name of the stage, which the PSP
/// copies to DRAM as the BIOS reset image (or, in A/B mode, the RW stage
/// loaded from the active RW FFS slot by `ro`).
pub const STAGE_UNIT: &str = "stage";
/// The immutable RO selector stage unit in A/B builds.
pub const RO_UNIT: &str = "ro";
/// Platform feature that bundles the monolithic stage runtime.
pub const STAGE_FEATURE: &str = "bundle";
/// Platform feature for the A/B RO selector stage.
pub const AB_RO_FEATURE: &str = "ab-ro";
/// The SMM image unit; packed into FFS as `smm.bin`.
pub const SMM_UNIT: &str = "smm";
/// Platform features of the SMM unit: the handler and its binding macro
/// with the SMM panic handler.
pub const SMM_FEATURES: [&str; 2] = ["smm", "bundle-smm"];
/// A/B RW-unit compiler input: a production X.509 DER certificate CrabEFI
/// trusts for capsule PKCS#7 signatures, supplied with
/// `fbuild --compiler-input FSTART_CAPSULE_TRUST_CERT=cert.der` and linked
/// into the RW stage only (`build.rs`, [`crate::ab::BUILD_CAPSULE_TRUST_CERT`]).
pub const CAPSULE_TRUST_CERT_ENV: &str = "FSTART_CAPSULE_TRUST_CERT";
/// Largest capsule trust certificate a build accepts.
pub const CAPSULE_TRUST_CERT_CAPACITY: u64 = 0x4000;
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
        SocId::Picasso | SocId::Zeppelin | SocId::Naples | SocId::Turin => None,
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

/// Static small-code-model rustflags shared by AMD stage binaries (`stage` and `ro`).
fn amd_stage_rustflags() -> std::vec::Vec<String> {
    [
        "-Zub-checks=no",
        "-Crelocation-model=static",
        "-Ccode-model=small",
        "-Clink-arg=-no-pie",
        "-Cno-redzone=yes",
        "-Zplt=yes",
        "--cfg",
        "curve25519_dalek_backend=\"serial\"",
        "--cfg",
        "sha1_backend=\"soft\"",
        "--cfg",
        "sha2_backend=\"soft\"",
        "--cfg",
        "sha2_backend_soft=\"compact\"",
    ]
    .map(String::from)
    .to_vec()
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
    Ok(CompilationUnit {
        name: name.into(),
        cargo_target: CargoTarget::BoardBinary,
        target: "x86_64-unknown-none".into(),
        features: vec![STAGE_FEATURE.into()],
        build_std: Some("core,alloc".into()),
        release_only: true,
        rustflags: amd_stage_rustflags(),
        linker_script: Some(layout.linker_script()?),
        environment_values: BTreeMap::new(),
        bindings: vec![],
        file_bindings: vec![],
        board_features: vec![],
        output: UnitOutput::Executable {
            expectations: layout.expectations()?,
            load_address: layout.image.base,
            flat_capacity: layout.image.size,
        },
    })
}

/// The immutable A/B RO selector stage: linked at `AB_RO_DRAM_BASE`
/// (`0x75f8_0000..0x7600_0000`) through `amd_psp_reset.S`.
fn ro_unit(host: &Host, ro_layout: &Layout) -> Result<CompilationUnit, String> {
    Ok(CompilationUnit {
        name: RO_UNIT.into(),
        cargo_target: CargoTarget::BoardBinary,
        target: "x86_64-unknown-none".into(),
        features: vec![AB_RO_FEATURE.into()],
        build_std: Some("core,alloc".into()),
        release_only: host.release_only,
        rustflags: amd_stage_rustflags(),
        linker_script: Some(ro_layout.linker_script()?),
        environment_values: BTreeMap::new(),
        bindings: vec![],
        file_bindings: vec![],
        board_features: vec![],
        output: UnitOutput::Executable {
            expectations: ro_layout.expectations()?,
            load_address: ro_layout.image.base,
            flat_capacity: ro_layout.image.size,
        },
    })
}

/// The updatable A/B RW stage: linked at `rw_base.early.base + AB_RW_IMAGE_OFFSET`,
/// entered at `_start_ram` from RO.
fn rw_stage_unit(
    host: &Host,
    rw_base: &Layout,
    payload: Payload,
    options: &HostOptions,
    capsule_cert: Option<&str>,
) -> Result<CompilationUnit, String> {
    use crate::ab::host as ab_host;
    let rw_link = ab_host::rw_link_layout(rw_base);
    let mut board_features = std::vec::Vec::new();
    if options.dev_keys {
        board_features.push("dev-keys".into());
    }
    if options.fail_trial {
        board_features.push("fail-trial".into());
    }
    Ok(CompilationUnit {
        name: STAGE_UNIT.into(),
        cargo_target: CargoTarget::BoardBinary,
        target: "x86_64-unknown-none".into(),
        features: core::iter::once("ab-rw")
            .chain(payload.feature(host.i2c_input))
            .map(String::from)
            .collect(),
        build_std: Some("core,alloc".into()),
        release_only: host.release_only,
        rustflags: amd_stage_rustflags(),
        linker_script: Some(ab_host::rw_linker_script(rw_base)?),
        environment_values: BTreeMap::new(),
        bindings: vec![],
        file_bindings: capsule_cert
            .map(|path| FileBinding {
                environment: CAPSULE_TRUST_CERT_ENV.into(),
                path: path.into(),
                capacity: CAPSULE_TRUST_CERT_CAPACITY,
            })
            .into_iter()
            .collect(),
        board_features,
        output: UnitOutput::Executable {
            expectations: ab_host::rw_expectations(rw_base)?,
            load_address: rw_link.image.base,
            flat_capacity: rw_link.image.size,
        },
    })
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

#[allow(clippy::too_many_arguments)]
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
        fw_version: 0,
        security_version: 0,
        rw_slot: false,
        omit_stages: vec![],
        image_family: None,
    }
}

/// The signed RW-slot FFS image for AMD RO/A/B: carries the LZ4-compressed RW
/// `stage` (bound as `BootstrapRole::Mainstage`), microcode, and payload.
#[allow(clippy::too_many_arguments)]
fn ab_ffs(
    layout: &Layout,
    ro_layout: &Layout,
    slot_base: u64,
    slot_size: u32,
    payload: Payload,
    config: Option<PayloadConfig>,
    microcode: Option<MicrocodeConfig>,
    options: &HostOptions,
    image_family: &'static str,
    tseg_size: u64,
    max_cpus: u16,
) -> FfsAssembly {
    use crate::ab::AB_RW_IMAGE_OFFSET;
    use fstart_core::{Compression, RunsFrom, StageConfig, hvec};
    use fstart_image_build::build_plan::BootstrapRole;

    let rw_load_addr = layout.early.base + AB_RW_IMAGE_OFFSET;
    let region = |name: &str, span: Region, kind| MemoryRegion {
        name: hstr(name),
        base: span.base,
        size: span.size,
        kind,
    };
    let stages = hvec([
        StageConfig {
            name: hstr(RO_UNIT),
            build: StageBuildConfig {
                load_next_stage: Some(hstr(STAGE_UNIT)),
                verify_firmware: true,
                ..Default::default()
            },
            load_addr: ro_layout.image.base,
            stack_size: ro_layout.stack.size as u32,
            heap_size: Some(ro_layout.heap.size as u32),
            runs_from: RunsFrom::Rom,
            compression: Compression::None,
            data_addr: Some(ro_layout.data.base),
        },
        StageConfig {
            name: hstr(STAGE_UNIT),
            build: StageBuildConfig {
                firmware_image: Some(FirmwareImageConfig::default()),
                verify_firmware: true,
                payload: payload != Payload::Halt,
                pci: true,
                acpi: true,
                ..Default::default()
            },
            load_addr: rw_load_addr,
            stack_size: layout.stack.size as u32,
            heap_size: Some(layout.heap.size as u32),
            runs_from: RunsFrom::Ram,
            compression: Compression::Lz4,
            data_addr: Some(layout.data.base),
        },
    ]);
    FfsAssembly {
        platform: Platform::X86_64,
        memory: vec![
            region("flash", layout.flash, fstart_core::RegionKind::Rom),
            region("early", layout.early, fstart_core::RegionKind::Ram),
        ],
        flash: None,
        bootstrap: vec![(STAGE_UNIT.into(), BootstrapRole::Mainstage)],
        stages: StageLayout::MultiStage(stages),
        security: fstart_core::default_security_config(),
        payload: config,
        microcode,
        data_assets: vec![],
        file_assets: vec![],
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
            // `build_rw_slot_image_with_root` only uses the slot size (all
            // RW-slot FFS offsets are slot-relative and no LocatorRef is
            // embedded); at runtime `ab::rw::mount_ab_ffs` publishes the actual
            // booted slot's CPU aperture (`rom_window_base + active_slot.offset`).
            firmware_image: FirmwareImagePolicy::memory_mapped(slot_base, u64::from(slot_size)),
            ..Default::default()
        },
        fw_version: options.fw_version.unwrap_or(1),
        security_version: options.security_version.unwrap_or(1),
        rw_slot: true,
        omit_stages: vec![RO_UNIT.into()],
        image_family: Some(image_family.into()),
    }
}

/// The build plan of the board `host` describes, with the build's
/// `options`.
pub fn resolve(
    host: &Host,
    selection: &BuildSelection,
    options: &HostOptions,
) -> Result<BuildPlan, PlanError> {
    if options.ab.unwrap_or(false) {
        return Err(format!("{} does not have an A/B update policy", host.name).into());
    }
    resolve_inner(host, selection, options, None, |_| Default::default())
}

fn resolve_inner(
    host: &Host,
    selection: &BuildSelection,
    options: &HostOptions,
    ab_cfg: Option<crate::board::AbUpdateConfig>,
    board_apcb: impl Fn(crate::board::SocId) -> fstart_image_build::amd::apcb::ApcbOverlay,
) -> Result<BuildPlan, PlanError> {
    selection.reject_debug()?;
    selection.validate_compiler_files()?;
    // An A/B RW stage takes a production capsule trust certificate; nothing
    // else takes compiler inputs.
    if selection
        .compiler_files
        .iter()
        .any(|input| ab_cfg.is_none() || input.environment != CAPSULE_TRUST_CERT_ENV)
    {
        return Err(format!(
            "{} takes no compiler inputs{}",
            host.name,
            if ab_cfg.is_some() {
                " but FSTART_CAPSULE_TRUST_CERT"
            } else {
                ""
            }
        )
        .into());
    }
    if host.max_cpus == 0 {
        return Err("CPU population must be nonzero".into());
    }
    let payload = Payload::select(selection, &options.x86_linux)?;
    let config = payload.config(&options.x86_linux)?;

    if let Some(ab_cfg) = ab_cfg {
        return resolve_ab(
            host,
            selection,
            options,
            payload,
            config,
            ab_cfg,
            &board_apcb,
        );
    }

    if options.dev_keys
        || options.fail_trial
        || options.fw_version.is_some()
        || options.security_version.is_some()
    {
        return Err(
            "dev-keys, fail-trial, fw-version and security-version require A/B mode (--option ab=true)"
                .into(),
        );
    }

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
        update: None,
        ab_supported: false,
        units: vec![smm_unit(host.max_cpus), stage_unit(host, payload)?],
    };
    plan.order()?;
    plan.validate_compiler_selections(selection)?;
    Ok(plan)
}

#[allow(clippy::too_many_arguments)]
fn resolve_ab(
    host: &Host,
    selection: &BuildSelection,
    options: &HostOptions,
    payload: Payload,
    config: Option<PayloadConfig>,
    ab_cfg: crate::board::AbUpdateConfig,
    board_apcb: &impl Fn(crate::board::SocId) -> fstart_image_build::amd::apcb::ApcbOverlay,
) -> Result<BuildPlan, PlanError> {
    use crate::rs::{Variant, ab as siena_ab};
    use crate::soc::Init;
    use crate::sp3::ab as sp3_ab;
    use crate::zeppelin::ab as zeppelin_ab;

    if payload == Payload::UefiBasic {
        return Err(
            "AMD A/B mode requires '--payload uefi' or '--payload uefi-ui', not 'uefi-basic'"
                .into(),
        );
    }
    if options.fail_trial && !options.dev_keys {
        return Err("fail-trial requires dev-keys=true".into());
    }
    let capsule_cert = selection
        .compiler_files
        .iter()
        .find(|input| input.environment == CAPSULE_TRUST_CERT_ENV)
        .map(|input| input.path.as_str());
    let (ro_layout, rw_base_layout, slot_offset, slot_size) = match &host.image {
        Image::Dual(_) => (
            sp3_ab::RO_LAYOUT,
            host.layout,
            sp3_ab::SLOT_A_OFFSET,
            sp3_ab::SLOT_SIZE,
        ),
        Image::Single(single) if single.soc == crate::siena::Dense::NAME => (
            siena_ab::RO_LAYOUT,
            host.layout,
            siena_ab::SLOT_A_OFFSET,
            siena_ab::SLOT_SIZE,
        ),
        Image::Single(single) if single.soc == crate::zeppelin::Zeppelin::NAME => (
            zeppelin_ab::RO_LAYOUT,
            zeppelin_ab::RW_BASE_LAYOUT,
            zeppelin_ab::SLOT_A_OFFSET,
            zeppelin_ab::SLOT_SIZE,
        ),
        _ => {
            return Err(format!(
                "{}: AMD A/B firmware updates are currently supported on SP3, Siena, and Zeppelin",
                host.name
            )
            .into());
        }
    };
    let slot_base = host.layout.flash.base + u64::from(slot_offset);
    let inputs = if payload == Payload::Linux {
        vec![InputFile {
            name: "kernel".into(),
            default: None,
            capacity: u64::from(slot_size),
        }]
    } else {
        vec![]
    };
    let images = {
        let make_ffs = |microcode| {
            ab_ffs(
                &rw_base_layout,
                &ro_layout,
                slot_base,
                slot_size,
                payload,
                config,
                microcode,
                options,
                ab_cfg.image_family,
                host.tseg_size,
                host.max_cpus,
            )
        };
        match &host.image {
            Image::Dual(image) => {
                image.ab_images(host, selection, options, make_ffs, board_apcb)?
            }
            Image::Single(image) => {
                image.ab_images(host, selection, options, make_ffs, board_apcb)?
            }
        }
    };
    let plan = BuildPlan {
        payload: payload.name().into(),
        platform: Platform::X86_64,
        stages: vec![RO_UNIT.into(), STAGE_UNIT.into()],
        inputs,
        images,
        run: None,
        options: Default::default(),
        update: Some(fstart_image_build::build_plan::FirmwareUpdateContract {
            firmware_guid: ab_cfg.firmware_guid,
            slot_size,
            ab: true,
            lowest_supported_version: ab_cfg.lowest_supported_version,
            rmap_region: "RW_SLOT".into(),
            capsule_trust_provisioned: options.dev_keys
                || capsule_cert.is_some()
                || !ab_cfg.capsule_trust_certs.is_empty(),
        }),
        ab_supported: true,
        units: vec![
            smm_unit(host.max_cpus),
            ro_unit(host, &ro_layout)?,
            rw_stage_unit(host, &rw_base_layout, payload, options, capsule_cert)?,
        ],
    };
    plan.order()?;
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
        [SocId::Genoa] => crate::rs::host::host::<crate::genoa::Stones>(B::MAX_CPUS),
        [SocId::Siena] => crate::rs::host::host::<crate::siena::Dense>(B::MAX_CPUS),
        _ => {
            return Err(format!(
                "{} carries SoCs one image cannot: one of Picasso, Zeppelin, Genoa and Siena, or the SP3 SoCs",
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
    use fstart_image_build::options::OptionStore;

    let ab_enabled = options.ab.unwrap_or(false);
    if let Some(halves) = B::SP5_HALVES {
        if ab_enabled
            || options.fw_version.is_some()
            || options.security_version.is_some()
            || options.dev_keys
            || options.fail_trial
        {
            return Err(format!("{} does not support A/B firmware updates", B::NAME).into());
        }
        return paired::resolve::<B>(halves, selection, options);
    }
    let mut host = host::<B>()?;
    let ab_cfg = if ab_enabled {
        let Some(cfg) = B::AB_UPDATE else {
            return Err(format!("{} does not support A/B firmware updates", B::NAME).into());
        };
        host.option_store = Some(OptionStore::Varstore {
            offset: crate::ab::AB_NVRAM_OFFSET,
            size: crate::ab::AB_NVRAM_SIZE,
        });
        Some(cfg)
    } else {
        None
    };
    let mut plan = resolve_inner(&host, selection, options, ab_cfg, |soc| {
        board_apcb_overlay::<B>(soc, options.vendor_apcb)
    })?;
    plan.options = self::options::<B>(&host, selection.log_level.as_deref())?;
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
