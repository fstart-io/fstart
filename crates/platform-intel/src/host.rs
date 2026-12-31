extern crate std;
use crate::facts::{BoardFacts, IntelBoardFacts, IntelPlatform, IntelPlatformConfig};
use fstart_image_build::{
    build_plan::{
        ArtifactBinding, BootImageFormat, BootstrapRole, BuildPlan, CompilationUnit, FfsAssembly,
        FfsStage, FspComponent, FspImage, InputFile, PlacedFspComponent, SmmFfsImage,
        SmmRelocation, SmmUnit, StageUnit, UnitOutput,
    },
    intel_plan::{CacheAsRam, IntelReservations, IntelStage, StageReservation},
    plan::{
        BuildSelection, FlashTransport, HostPlan, PlanError, ResolvedPlan, Span, X86LinuxOptions,
    },
    slots::{SlotBoot, SlotPlan, SlotSupport},
    x86_flash::X86FlashKind,
    x86_payload::X86Payload,
};

use std::{format, string::ToString, vec, vec::Vec};

/// Intel platforms accept authenticated file assets as well as Linux policy.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Options {
    #[serde(rename = "file-assets")]
    pub file_assets: Option<std::string::String>,
    /// The directory with the FSP of a platform whose FSP is not public.
    pub blobs: Option<std::string::String>,
    #[serde(flatten)]
    pub linux: X86LinuxOptions,
}

pub struct Plan<B>(core::marker::PhantomData<B>);
impl<B: IntelBoardFacts> HostPlan<B> for Plan<B> {
    type Options = Options;

    fn resolve(selection: BuildSelection, options: Options) -> Result<ResolvedPlan, PlanError> {
        let takes_blobs = B::Platform::FSP
            .is_some_and(|fsp| matches!(fsp.image, crate::facts::FspSource::Supplied(_)));
        if options.blobs.is_some() && !takes_blobs {
            return Err("this platform takes no blob directory".into());
        }
        // Explicit image configuration carries private authenticated data (such
        // as a discrete GPU ROM), never silently discovered board-local files.
        let assets = options
            .file_assets
            .as_deref()
            .map(|path| {
                std::fs::read(path)
                    .map_err(|error| format!("Intel image config: {error}"))
                    .and_then(|bytes| image_assets(&bytes))
            })
            .transpose()?
            .unwrap_or_default();
        let log_level = selection.log_level.clone();
        let mut plan = resolve::<B>(selection, options.linux)?;
        plan.options = self::options::<B>(log_level.as_deref())?;
        let stage_names = plan.stages.clone();
        let Some(fstart_image_build::build_plan::ImageStep {
            operation: fstart_image_build::build_plan::ImageOperation::Ffs(image),
            ..
        }) = plan.images.first_mut()
        else {
            return Err("Intel FFS image missing".into());
        };
        for asset in assets {
            if image
                .data_assets
                .iter()
                .chain(&stage_names)
                .any(|name| name == asset.name.as_str())
                || matches!(
                    asset.name.as_str(),
                    "cpu_microcode_blob.bin" | "payload" | "linux-manifest"
                )
            {
                return Err(format!("duplicate Intel data asset: {}", asset.name).into());
            }
            image.file_assets.push(asset);
        }
        Ok(plan)
    }
}

impl<B> fstart_image_build::acpi::HostAcpi<B> for Plan<B>
where
    B: crate::acpi::BoardAcpi,
    B::Platform: crate::acpi::HostAcpiChipset,
{
    fn acpi_baselines(
        base: u64,
    ) -> Result<fstart_image_build::acpi::AcpiOutcome, std::string::String> {
        Ok(fstart_image_build::acpi::AcpiOutcome::Images {
            images: vec![crate::acpi::baseline::<B>(base)?],
        })
    }
}

/// Parse the explicit Intel image configuration. Paths are workspace-relative,
/// as for every FFS file asset. Reject unknown keys and duplicate FFS names.
fn image_assets(bytes: &[u8]) -> Result<Vec<fstart_core::board::FileAsset>, std::string::String> {
    let mut config: std::collections::BTreeMap<
        std::string::String,
        Vec<fstart_core::board::FileAsset>,
    > = serde_json::from_slice(bytes).map_err(|error| format!("Intel image config: {error}"))?;
    let assets = config.remove("file_assets").unwrap_or_default();
    if !config.is_empty() {
        return Err("unknown Intel image configuration field".into());
    }
    if assets.len() > 8 {
        return Err("too many Intel file assets".into());
    }
    for (index, asset) in assets.iter().enumerate() {
        if asset.name.is_empty()
            || asset.path.is_empty()
            || assets[..index]
                .iter()
                .any(|previous| previous.name == asset.name)
        {
            return Err("empty or duplicate Intel file asset".into());
        }
    }
    Ok(assets)
}

/// The options a build of `B` at `log_level` offers, kept in CMOS: the
/// console level it starts at, the chipset's, the board's, in the order
/// the ramstage resolves them.
pub fn options<B: IntelBoardFacts>(
    log_level: Option<&str>,
) -> Result<fstart_image_build::options::Options, std::string::String> {
    use fstart_image_build::options::{OptionStore, collect};
    let level = fstart_log::start_level(log_level.map(fstart_log::parse_verbosity));
    let window = crate::facts::OPTION_WINDOW;
    let store = OptionStore::Cmos {
        first: window.first,
        last: window.last,
    };
    collect(Some(store), |each| {
        fstart_options::describe(&fstart_log::option::KNOBS, &level, each);
        B::CONFIG.describe_options(each);
        for set in B::OPTIONS {
            set.describe(each);
        }
    })
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Debug {
    ehci: bool,
    flash_console: bool,
}

impl Debug {
    fn select(
        ehci_debug: bool,
        options: &[std::string::String],
    ) -> Result<Self, std::string::String> {
        let mut debug = Self::default();
        for option in options {
            match option.as_str() {
                "ehci" if ehci_debug => debug.ehci = true,
                "ehci" => {
                    return Err(
                        "no enabled EHCI debug controller, or its BAR overlaps a chipset decode"
                            .into(),
                    );
                }
                "flash-console" => debug.flash_console = true,
                other => return Err(format!("Intel platforms have no debug option '{other}'")),
            }
        }
        Ok(debug)
    }

    fn features(self) -> impl Iterator<Item = std::string::String> {
        [
            (self.ehci, "ehci-console"),
            (self.flash_console, "flash-console"),
        ]
        .into_iter()
        .filter_map(|(selected, feature)| selected.then_some(feature.into()))
    }
}

pub fn reservations<P: IntelPlatform>(
    facts: BoardFacts,
    flash_console: bool,
) -> Result<IntelReservations, std::string::String> {
    let (flash, firmware) =
        fstart_image_build::plan::FlashTransport::from(facts.flash).windows()?;
    if flash.size != u64::from(facts.flash_size) {
        return Err("layout differs from physical flash capacity".into());
    }
    let span = |base, size| Span { base, size };
    let car = span(P::CAR_BASE, P::CAR_SIZE);
    let cache_prefix = u64::from(facts.mutable_prefix(flash_console));
    if firmware.size <= cache_prefix + 4096 {
        return Err("mutable flash regions leave no reset image capacity".into());
    }
    let windows = P::STAGE_WINDOWS;
    let postcar = if facts.ramstage_compression::<P>() == fstart_core::Compression::Lzma {
        let stack = 0x1_0000;
        // 1088 KiB for the decoder's bounded allocations, rounded up for
        // heap metadata. Leave another 64 KiB for BSS and alignment.
        let heap = 0x12_0000;
        StageReservation {
            image: span(windows.postcar, 0x20000),
            writable: span(windows.postcar + 0x20000, heap + stack + 0x1_0000),
            stack,
            heap,
        }
    } else {
        StageReservation {
            image: span(windows.postcar, 0x20000),
            writable: span(windows.postcar + 0x20000, 0x10000),
            stack: 0x2000,
            heap: 0,
        }
    };
    let reservations = IntelReservations {
        cache_as_ram: match P::FSP.and_then(|fsp| fsp.temp_ram) {
            None => CacheAsRam::Native,
            Some(temp_ram) => CacheAsRam::Fsp {
                fsp_t: temp_ram.base.into(),
                window: span(temp_ram.car.0.into(), temp_ram.car.1.into()),
            },
        },
        flash,
        firmware,
        bootstrap_ram: span(0x100000, 0x3ff00000),
        bootblock: StageReservation {
            // This is the legal XIP address window, not a reserved media slot.
            // The linker places the actual initialized image at its upper end.
            image: span(firmware.base + cache_prefix, firmware.size - cache_prefix),
            writable: car,
            // RO verifies slot signatures on this stack. The smallest CAR
            // also has to hold the handoff, IDT, data and BSS.
            stack: if facts.protected_mode {
                P::BOOTBLOCK_STACK
            } else {
                P::BOOTBLOCK_STACK.max(22 * 1024)
            },
            heap: 0,
        },
        postcar,
        ramstage: StageReservation {
            image: span(windows.ramstage, 0x400000),
            writable: span(windows.ramstage + 0x400000, 0xc00000),
            stack: 0x400000,
            heap: 0x200000,
        },
        low_memory: span(0, 0x100000),
        // Firmware store: S3 stage caches (about 1 MiB for a payload-enabled
        // release ramstage), the training record and ACPI/SMBIOS tables. Only
        // the used part stays reserved.
        store: span(windows.store, 0x400000),
    };
    reservations.validate()?;
    Ok(reservations)
}

pub fn resolve<B: IntelBoardFacts>(
    selection: BuildSelection,
    x86_linux: X86LinuxOptions,
) -> Result<BuildPlan, PlanError> {
    resolve_for::<B::Platform>(
        B::FACTS,
        B::CONFIG.max_cpus(),
        B::CONFIG.ehci_debug().is_some(),
        selection,
        x86_linux,
    )
}

fn resolve_for<P: IntelPlatform>(
    facts: BoardFacts,
    max_cpus: u16,
    ehci_debug: bool,
    selection: BuildSelection,
    x86_linux: X86LinuxOptions,
) -> Result<BuildPlan, PlanError> {
    let debug = Debug::select(ehci_debug, &selection.debug)?;
    let supported = {
        use X86Payload::{Coreboot, Crabios, Halt, Linux, Uefi, UefiBasic, UefiUi};
        [Halt, Linux, Uefi, UefiUi, UefiBasic, Crabios, Coreboot]
    };
    let payload = X86Payload::select(&selection, &x86_linux, "Intel", &supported)?;
    let reservations = reservations::<P>(facts, debug.flash_console)?;
    let bios_size = reservations.firmware.size;
    if payload.is_uefi() && facts.protected_mode {
        return Err(PlanError::unsupported_payload(
            "the UEFI payload requires long mode",
        ));
    }
    if payload.is_uefi() && bios_size <= 0x8_0000 {
        return Err(PlanError::unsupported_payload(format!(
            "UEFI payloads do not fit in the {bios_size:#x}-byte BIOS window"
        )));
    }
    if payload == X86Payload::UefiUi && bios_size <= 0x10_0000 {
        return Err(PlanError::unsupported_payload(format!(
            "the graphical menu would all but fill the {bios_size:#x}-byte BIOS window, use uefi"
        )));
    }
    if payload == X86Payload::Crabios && bios_size <= 0x8_0000 {
        return Err(PlanError::unsupported_payload(format!(
            "crabios does not fit in the {bios_size:#x}-byte BIOS window"
        )));
    }
    if payload == X86Payload::Crabios && (debug.ehci || debug.flash_console) {
        return Err(
            "crabios stays resident and resets the EHCI controller: no --debug consoles".into(),
        );
    }
    if max_cpus == 0 {
        return Err("CPU population must be nonzero".into());
    }
    let platform = if facts.protected_mode {
        fstart_core::Platform::X86
    } else {
        fstart_core::Platform::X86_64
    };
    let flash = FlashTransport::from(facts.flash);
    let bios_offset = match flash.decode()? {
        fstart_core::FlashLayout::IntelIfd(layout) => {
            layout.bios_region().ok_or("missing BIOS region")?.offset
        }
        fstart_core::FlashLayout::X86Legacy(_) => 0,
    };
    let mut mutable_regions = fstart_core::board::MutableFlashRegions::new();
    if facts.memory_cache {
        mutable_regions
            .push(fstart_core::board::MutableFlashRegion {
                name: fstart_core::hstr("mrc-cache"),
                size: crate::memory_cache::EXTENT_SIZE,
                alignment: crate::memory_cache::BANK_SIZE,
            })
            .expect("MRC prefix fits the region transport");
    }
    if facts.variable_storage {
        mutable_regions
            .push(fstart_core::board::MutableFlashRegion {
                name: fstart_core::hstr("varstore"),
                size: crate::facts::VARSTORE_SIZE,
                alignment: 0x10000,
            })
            .expect("varstore prefix fits the region transport");
    }
    if debug.flash_console {
        mutable_regions
            .push(fstart_core::board::MutableFlashRegion {
                name: fstart_core::hstr("console"),
                size: crate::facts::FLASH_CONSOLE_SIZE,
                alignment: 0x10000,
            })
            .expect("console prefix fits the region transport");
    }
    let prefix = u64::from(fstart_core::board::mutable_prefix_size(
        &mutable_regions,
        bios_offset,
    )?);
    if reservations.bootblock.image.base != reservations.firmware.base + prefix
        || reservations.firmware.size.checked_sub(prefix) != Some(reservations.bootblock.image.size)
    {
        return Err("mutable cache and reset image geometry differ".into());
    }

    let prolog = if facts.protected_mode {
        None
    } else {
        Some(reservations.prolog_body(P::FIT)?)
    };
    let smm = fstart_core::SmmConfig {
        entry_points: Some(max_cpus),
        stack_size: 0x1000,
        ..Default::default()
    };
    // Long-mode SMM images are copied without absolute-address fixups;
    // their data references must be RIP-relative. The 32-bit loader rebases
    // its audited absolute references instead.
    let mut units = vec![
        SmmUnit {
            name: "smm".into(),
            platform,
            features: vec!["bundle-smm".into()],
            relocation: if platform == fstart_core::Platform::X86 {
                SmmRelocation::Static
            } else {
                SmmRelocation::Pie
            },
            environment_values: std::collections::BTreeMap::new(),
            image: fstart_image_build::smm_image::ImageOptions {
                entry_count: smm.entry_points.unwrap_or(max_cpus),
                stack_size: smm.stack_size,
                coreboot_module_args: smm.coreboot.module_args,
                coreboot_header: smm.coreboot.emit_header,
            },
        }
        .into(),
    ];
    // RIP-relative XIP references span ROM and CAR without the large
    // model's absolute calls; DRAM stages share the same relocation model
    // (linked with -no-pie) so all three stages reuse one Cargo target dir.
    // 32-bit x86 reaches the whole 4 GiB space with static references.
    let codegen: &'static [&'static str] = if platform == fstart_core::Platform::X86_64 {
        &[
            "-Crelocation-model=pic",
            "-Ccode-model=small",
            "-Clink-arg=-no-pie",
            "-Zplt=yes",
        ]
    } else {
        &[
            "-Crelocation-model=static",
            "-Ccode-model=small",
            "-Clink-arg=-no-pie",
            "-Zplt=yes",
        ]
    };
    let ramstage_compression = facts.ramstage_compression::<P>();
    let roles = [
        IntelStage::Bootblock,
        IntelStage::Postcar,
        IntelStage::Ramstage,
    ];
    let mut ffs_stages = Vec::with_capacity(roles.len());
    for role in roles {
        let ram = role == IntelStage::Ramstage;
        let boot = role == IntelStage::Bootblock;
        let reservation = reservations.stage(role);
        let mut features = vec!["bundle".into()];
        features.extend(debug.features());
        if ram {
            features.extend(payload.feature().map(ToString::to_string));
        }
        let mut bindings = vec![];
        if ram && smm.coreboot.emit_header {
            bindings.push(ArtifactBinding {
                producer: "smm".into(),
                artifact: "header".into(),
                environment: "FSTART_SMM_COREBOOT_HEADER".into(),
            });
        }
        let (linker_script, expectations, storage) = match &prolog {
            Some(reset) if boot => {
                let mut expectations = reset.elf_expectations()?;
                expectations.stack_audit = reservations.stack_audit(role);
                (reset.linker_script()?, expectations, reset.body_storage())
            }
            _ => (
                fstart_image_build::linker::resolved_intel(
                    &reservations,
                    role,
                    !P::FIT,
                    platform,
                    P::FIT,
                )?,
                reservations.elf_expectations(role, platform)?,
                if boot {
                    reservation.image
                } else {
                    reservation.load_window()?
                },
            ),
        };
        let mut stage = CompilationUnit::from(StageUnit {
            name: role.name().into(),
            platform,
            features,
            codegen,
            linker_script,
            output: UnitOutput::Executable {
                expectations,
                load_address: storage.base,
                flat_capacity: storage.size,
            },
        });
        stage.rustflags.push("-Zemit-stack-sizes".into());
        stage.bindings = bindings;
        units.push(stage);
        ffs_stages.push(FfsStage {
            name: role.name().into(),
            load_addr: storage.base,
            compression: match role {
                IntelStage::Bootblock => fstart_core::Compression::None,
                IntelStage::Postcar => crate::compression::POSTCAR,
                IntelStage::Ramstage => ramstage_compression,
            },
            external: false,
            xip: boot && prolog.is_none(),
            load_next_stage: match role {
                IntelStage::Bootblock => Some("postcar".into()),
                IntelStage::Postcar => Some("ramstage".into()),
                IntelStage::Ramstage => None,
            },
        });
    }

    let payload_config = payload.config(&x86_linux, crate::compression::PAYLOAD)?;
    let mut microcode = fstart_core::hvec([]);
    for name in P::MICROCODE_SIGNATURES {
        microcode
            .push(
                format!("3rdparty/intel-microcode/intel-ucode/{name}")
                    .as_str()
                    .try_into()
                    .map_err(|_| "microcode path too long")?,
            )
            .map_err(|_| "too many microcode files")?;
    }
    let fsp = P::FSP.map(|fsp| {
        let component = |build: fstart_fsp::Identity| FspComponent {
            image_id: build.image_id,
            image_revision: build.image_revision,
            extended_image_revision: build.extended_image_revision,
        };
        FspImage {
            path: match fsp.image {
                crate::facts::FspSource::Public(path) => {
                    format!("{}/{path}", FspImage::PUBLIC)
                }
                crate::facts::FspSource::Supplied(name) => {
                    format!("{}/{name}", fstart_image_build::files::BLOBS_DIR)
                }
            },
            temp_ram: fsp.temp_ram.map(|temp_ram| PlacedFspComponent {
                build: component(temp_ram.build),
                base: temp_ram.base.into(),
            }),
            memory: PlacedFspComponent {
                build: component(fsp.memory_build),
                base: fsp.memory_base.into(),
            },
            silicon: component(fsp.silicon_build),
        }
    });
    // A kernel payload is the one assembler input a caller may supply instead
    // of a board file. The capacity is the whole flash window: the assembler
    // enforces what actually fits, this only rejects absurd files early.
    let inputs = payload_config
        .as_ref()
        .and_then(|payload| match &payload.kind {
            fstart_core::PayloadKind::LinuxBoot(linux) => Some(&linux.kernel_file),
            fstart_core::PayloadKind::Coreboot { file } => Some(file),
            _ => None,
        })
        .map(|file| InputFile {
            name: "kernel".into(),
            default: file.as_ref().map(ToString::to_string),
            capacity: reservations.firmware.size,
        })
        .into_iter()
        .collect::<Vec<_>>();
    let mut bootstrap = vec![
        ("postcar".into(), BootstrapRole::Postcar),
        ("ramstage".into(), BootstrapRole::Mainstage),
    ];
    let mut file_alignments = vec![];
    let mut firmware = reservations.firmware;
    let (kind, slots) = if let Some(reset) = prolog {
        bootstrap.insert(0, ("bootblock".into(), BootstrapRole::First));
        file_alignments.push(fstart_image_build::build_plan::FileAlignment {
            file: "bootblock".into(),
            alignment: 4096,
        });
        // Slots count from the chip, not from the start of the BIOS region.
        // Keep the descriptor, ME and mutable BIOS prefix below every copy,
        // and the silicon's fixed-address code beside the reset prolog in RO.
        const BLOCK: u64 = 0x1_0000;
        let reserved = (u64::from(bios_offset) + prefix).next_multiple_of(BLOCK);
        let top = P::FSP.map_or(reset.prolog.base, |fsp| u64::from(fsp.fixed_base));
        let size = reservations.flash.size;
        let base = reservations.flash.base + reserved;
        let area = Span {
            base,
            size: top.checked_sub(base).ok_or("no room for Intel FFS")?,
        };
        firmware = Span {
            base,
            size: size - reserved,
        };
        let slots = SlotPlan {
            flash: reservations.flash,
            area,
            alignment: BLOCK,
            boot: SlotBoot::Prolog {
                prolog: reset.prolog,
                end: firmware.end()?,
            },
        };
        // Plain images only overlay the reset path and RO's own tables.
        // SlotPlan retains the full space needed by a slotted deployment.
        let reset_size = fstart_core::prolog::CAR_RESET_SIZE;
        let reset_base = reservations.flash.end()? - reset_size;
        let plain_top = P::FSP.map_or(reset_base, |fsp| u64::from(fsp.fixed_base));
        let mut config = reset.flash_config(plain_top - base, None)?;
        config.prolog = Span {
            base: reset_base,
            size: reset_size,
        };
        use fstart_driver_intel::{IntelSouthbridgeDriver, southbridge::spi::SpiHost};
        let support = match <P::Config as IntelPlatformConfig>::Southbridge::SPI {
            SpiHost::Unsupported => SlotSupport::FactoryOnly,
            SpiHost::Ich7 => SlotSupport::ConfirmOnly,
            SpiHost::LpcBridge | SpiHost::PciFunction => SlotSupport::RequiresLock,
        };
        let kind = X86FlashKind::PrologBody {
            support,
            size,
            ffs_offset: reserved,
            config,
            intel: Some(std::boxed::Box::new(flash)),
        };
        (kind, Some(slots))
    } else {
        (X86FlashKind::Intel(flash), None)
    };
    let assembly = FfsAssembly {
        platform,
        bootstrap,
        stages: ffs_stages,
        security: fstart_core::default_security_config(),
        payload: payload_config,
        microcode: Some(fstart_core::board::MicrocodeConfig::Intel(
            fstart_core::board::IntelMicrocodeConfig {
                files: microcode,
                early: !P::FIT,
                mp: true,
                fit: P::FIT,
            },
        )),
        data_assets: facts.data_assets.iter().map(ToString::to_string).collect(),
        file_assets: vec![],
        file_alignments,
        smm: Some(SmmFfsImage {
            unit: "smm".into(),
            amd_tseg_check: None,
        }),
        fsp,
        boot_image_format: BootImageFormat::None,
        build: fstart_core::BoardBuildPolicy {
            mutable_regions,
            firmware_image: fstart_core::FirmwareImagePolicy::memory_mapped(
                firmware.base,
                firmware.size,
            ),
            ..Default::default()
        },
    };
    let flash_step = fstart_image_build::build_plan::ImageStep::new(
        "flash",
        fstart_image_build::build_plan::ImageOperation::X86Flash(std::boxed::Box::new(
            fstart_image_build::x86_flash::X86FlashAssembly {
                ffs: fstart_image_build::build_plan::ImageStep::FFS.into(),
                stage_unit: IntelStage::Bootblock.name().into(),
                kind,
            },
        )),
    );
    BuildPlan {
        slots,
        options: Default::default(),
        payload: payload.name().into(),
        units,
        stages: roles.iter().map(|r| r.name().into()).collect(),
        platform,
        images: vec![assembly.into(), flash_step],
        // QEMU emulates none of these chipsets: q35 is not an i945, and
        // its own boards (fstart-platform-qemu) carry its run recipe.
        run: None,
        inputs,
    }
    .place(selection.layout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::legacy_cpu::{Fcbga559, LegacyCpu, Socket441, SocketM};
    use fstart_core::{
        ConstVec, IntelIfdFlashLayout, IntelIfdRegion as Kind, IntelIfdRegionConfig as Region,
    };

    type Gm965 = crate::gm965::Gm965Ich8<SocketM<0xfef0_0000, 0x80000>>;
    type I945 = crate::i945::I945Ich7<Socket441>;
    type Pineview = crate::pineview::PineviewIch7<Fcbga559>;

    const DESCRIPTOR: Region = Region {
        kind: Kind::Descriptor,
        offset: 0,
        size: 0x1000,
    };
    const FLASH: IntelIfdFlashLayout =
        IntelIfdFlashLayout::new(ConstVec::new(DESCRIPTOR).push(DESCRIPTOR).push(Region {
            kind: Kind::Bios,
            offset: 0x280000,
            size: 0x180000,
        }));
    const FACTS: BoardFacts = BoardFacts::new(fstart_core::FlashLayout::IntelIfd(FLASH), 0x400000);

    fn resolve(
        facts: BoardFacts,
        selection: BuildSelection,
    ) -> Result<BuildPlan, std::string::String> {
        let options = selection.options().map_err(|e| e.to_string())?;
        resolve_for::<Gm965>(facts, 2, false, selection, options).map_err(|e| e.to_string())
    }

    fn microcode_files(plan: &BuildPlan) -> Vec<std::string::String> {
        let Some(fstart_core::board::MicrocodeConfig::Intel(mc)) =
            &plan.ffs_assembly().unwrap().microcode
        else {
            panic!("expected Intel microcode")
        };
        mc.files.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn explicit_image_assets_are_bounded_and_unambiguous() {
        let mut selection = BuildSelection::default();
        selection.set_option("file-assets", "private/t61.json");
        assert_eq!(
            selection
                .options::<Options>()
                .unwrap()
                .file_assets
                .as_deref(),
            Some("private/t61.json")
        );
        let assets = image_assets(
            br#"{"file_assets":[{"name":"pci10de,0429.rom","path":"private/nvs140m.rom"}]}"#,
        )
        .unwrap();
        assert_eq!(assets.len(), 1);
        assert_eq!(assets[0].name.as_str(), "pci10de,0429.rom");
        assert!(image_assets(br#"{}"#).unwrap().is_empty());
        for bad in [
            br#"{"unknown":[]}"#.as_slice(),
            br#"{"file_assets":[{"name":"","path":"a"}]}"#,
            br#"{"file_assets":[{"name":"a","path":""}]}"#,
            br#"{"file_assets":[{"name":"a","path":"one"},{"name":"a","path":"two"}]}"#,
        ] {
            assert!(image_assets(bad).is_err());
        }
    }

    #[test]
    fn file_assets_reach_ffs_without_shadowing_firmware_files() {
        struct Board;
        impl IntelBoardFacts for Board {
            type Platform = Gm965;
            const CONFIG: &'static crate::gm965::Gm965Ich8Platform =
                &crate::gm965::Gm965Ich8Config::new()
                    .max_cpus(2)
                    .spd_addresses([0x50, 0, 0x51, 0])
                    .build();
            const FACTS: BoardFacts = FACTS.with_data_assets(&["data.vbt"]);
        }
        let path =
            std::env::temp_dir().join(format!("fstart-intel-assets-{}.json", std::process::id()));
        for name in [
            "pci10de,0429.rom",
            "data.vbt",
            "ramstage",
            "cpu_microcode_blob.bin",
        ] {
            std::fs::write(
                &path,
                serde_json::to_vec(&serde_json::json!({
                    "file_assets": [{"name": name, "path": "private/video.rom"}]
                }))
                .unwrap(),
            )
            .unwrap();
            let mut selection = BuildSelection::default();
            selection.set_option("file-assets", path.to_str().unwrap());
            let options = selection.options::<Options>().unwrap();
            let plan = Plan::<Board>::resolve(selection, options);
            if name == "pci10de,0429.rom" {
                let plan = plan.unwrap();
                let image = plan.ffs_assembly().unwrap();
                assert_eq!(image.file_assets.len(), 1);
                assert_eq!(image.file_assets[0].name.as_str(), name);
                assert_eq!(image.data_assets, ["data.vbt"]);
            } else {
                assert!(plan.is_err(), "{name}");
            }
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn mutable_regions_come_from_the_runtime_owners_and_survive_transport() {
        let plan = resolve(
            FACTS.with_memory_cache(),
            BuildSelection {
                debug: vec!["flash-console".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let regions = &plan.ffs_assembly().unwrap().build.mutable_regions;
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0].name, "mrc-cache");
        assert_eq!(regions[0].size, crate::memory_cache::EXTENT_SIZE);
        assert_eq!(regions[0].alignment, crate::memory_cache::BANK_SIZE);
        assert_eq!(regions[1].name, "console");
        assert_eq!(regions[1].size, crate::facts::FLASH_CONSOLE_SIZE);
        let mut bad = regions.clone();
        bad[0].alignment = 3;
        assert!(fstart_core::board::mutable_prefix_size(&bad, 0x280000).is_err());
    }

    #[test]
    fn varstore_mutable_region_follows_mrc_cache_and_precedes_console() {
        let facts = FACTS.with_memory_cache().with_variable_storage();
        assert_eq!(
            facts.varstore_offset(),
            Some(crate::memory_cache::EXTENT_SIZE)
        );
        assert_eq!(
            facts.mutable_prefix(true),
            crate::memory_cache::EXTENT_SIZE
                + crate::facts::VARSTORE_SIZE
                + crate::facts::FLASH_CONSOLE_SIZE
        );
        let plan = resolve(
            facts,
            BuildSelection {
                debug: vec!["flash-console".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let regions = &plan.ffs_assembly().unwrap().build.mutable_regions;
        let names: Vec<&str> = regions.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["mrc-cache", "varstore", "console"]);
        assert_eq!(regions[1].size, crate::facts::VARSTORE_SIZE);
    }

    #[test]
    fn board_binding_drives_host_identity_and_population() {
        struct Board;
        static CONFIG: crate::i945::I945Ich7Platform = crate::i945::I945Ich7Config::new()
            .spd_addresses([0x50, 0, 0, 0])
            .max_cpus(4)
            .build();
        impl IntelBoardFacts for Board {
            type Platform = I945;
            const CONFIG: &'static crate::i945::I945Ich7Platform = &CONFIG;
            const FACTS: BoardFacts = FACTS;
        }
        let plan = super::resolve::<Board>(BuildSelection::default(), Default::default()).unwrap();
        let UnitOutput::SmmImage { entry_count, .. } = &plan.unit("smm").unwrap().output else {
            panic!("expected SMM unit")
        };
        assert_eq!(*entry_count, 4);
        assert_eq!(
            reservations::<I945>(FACTS, false)
                .unwrap()
                .bootblock
                .writable
                .base,
            <Socket441 as LegacyCpu>::CAR_BASE
        );
        assert_eq!(microcode_files(&plan).len(), 2);
        assert!(
            resolve_for::<I945>(
                FACTS,
                0,
                false,
                BuildSelection::default(),
                Default::default()
            )
            .is_err()
        );
    }
    #[test]
    fn platform_selects_target_payload_stage_bundles_and_smm() {
        let default = resolve(FACTS, BuildSelection::default()).unwrap();
        assert_eq!(default.platform.target_triple(), "x86_64-unknown-none");
        assert_eq!(default.payload, "halt");
        // FACTS has a 1.5 MiB BIOS region, so every payload uses LZMA.
        let compressions: Vec<_> = default
            .ffs_assembly()
            .unwrap()
            .stages
            .iter()
            .map(|stage| stage.compression)
            .collect();
        assert_eq!(
            compressions,
            [
                fstart_core::Compression::None,
                crate::compression::POSTCAR,
                fstart_core::Compression::Lzma,
            ]
        );
        assert_ne!(reservations::<Gm965>(FACTS, false).unwrap().postcar.heap, 0);
        let uefi = resolve(
            FACTS,
            BuildSelection {
                payload: Some("uefi".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(uefi.unit("bootblock").unwrap().features, ["bundle"]);
        assert_eq!(uefi.unit("postcar").unwrap().features, ["bundle"]);
        assert_eq!(
            uefi.ffs_assembly().unwrap().stages[2].compression,
            fstart_core::Compression::Lzma
        );
        assert_eq!(
            uefi.unit("ramstage").unwrap().features,
            ["bundle", "payload-uefi"]
        );
        assert_eq!(uefi.unit("smm").unwrap().features, ["bundle-smm"]);
        assert!(
            uefi.units
                .iter()
                .all(|unit| unit.environment_values.is_empty())
        );
        let linux = resolve(
            FACTS,
            BuildSelection {
                payload: Some("linux".into()),
                options: [
                    ("x86-linux-kernel-load-addr".into(), "0x2000000".into()),
                    ("x86-linux-bootargs".into(), "console=ttyS0".into()),
                    ("x86-linux-print-mtrrs".into(), "true".into()),
                ]
                .into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            linux.unit("ramstage").unwrap().features,
            ["bundle", "payload-linux"]
        );
        let payload = linux.ffs_assembly().unwrap().payload.as_ref().unwrap();
        let fstart_core::PayloadKind::LinuxBoot(linux) = &payload.kind else {
            panic!("expected Linux")
        };
        let x86 = linux.x86.as_ref().unwrap();
        assert_eq!(linux.kernel_load_addr, 0x0200_0000);
        assert_eq!(x86.zero_page_addr, 0x0009_0000);
        assert_eq!(linux.bootargs.as_deref(), Some("console=ttyS0"));
        assert!(x86.print_mtrrs);
    }

    #[test]
    fn stage_code_models_match_xip_and_dram_placement() {
        let plan = resolve(FACTS, BuildSelection::default()).unwrap();
        let smm = plan.unit("smm").unwrap();
        assert!(smm.rustflags.contains(&"-Crelocation-model=pie".into()));
        assert!(smm.rustflags.contains(&"-Zplt=yes".into()));
        let protected = resolve_for::<I945>(
            FACTS.with_protected_mode(),
            2,
            false,
            BuildSelection::default(),
            Default::default(),
        )
        .unwrap();
        let smm32 = protected.unit("smm").unwrap();
        assert!(
            smm32
                .rustflags
                .contains(&"-Crelocation-model=static".into())
        );
        assert!(smm32.rustflags.contains(&"-Zplt=yes".into()));
        for name in ["bootblock", "postcar", "ramstage"] {
            let unit = plan.unit(name).unwrap();
            assert!(unit.board_features.is_empty());
            let script = unit.linker_script.as_ref().unwrap();
            // FACTS has a 1.5 MiB BIOS region so postcar gets a heap for LZMA.
            assert_eq!(script.contains("_FSTART_HEAP ="), name != "bootblock");
            // Protected-mode boards stay on LZ4, leaving postcar without a heap.
            let script32 = protected
                .unit(name)
                .unwrap()
                .linker_script
                .as_ref()
                .unwrap();
            assert_eq!(script32.contains("_FSTART_HEAP ="), name == "ramstage");
            assert!(unit.rustflags.contains(&"-Ccode-model=small".into()));
            assert!(unit.rustflags.contains(&"-Clink-arg=-no-pie".into()));
            assert!(unit.rustflags.contains(&"-Zplt=yes".into()));
            assert!(unit.rustflags.contains(&"-Crelocation-model=pic".into()));
            assert!(
                protected
                    .unit(name)
                    .unwrap()
                    .rustflags
                    .contains(&"-Crelocation-model=static".into())
            );
            assert!(
                unit.linker_script
                    .as_ref()
                    .unwrap()
                    .contains("*(.got) *(.got.plt)")
                    || name != "bootblock"
            );
        }
    }

    #[test]
    fn x86_linux_options_require_the_linux_payload() {
        let selection = BuildSelection {
            options: [("x86-linux-bootargs".into(), "console=ttyS0".into())].into(),
            ..Default::default()
        };
        assert_eq!(
            resolve(FACTS, selection).unwrap_err(),
            "x86 Linux options require '--payload linux'"
        );
    }

    #[test]
    fn uefi_uses_bios_capacity_not_chip_size() {
        use fstart_core::{FlashLayout, X86LegacyFlashLayout};
        let select = |size, payload: &str| {
            let facts =
                BoardFacts::new(FlashLayout::X86Legacy(X86LegacyFlashLayout { size }), size);
            resolve(
                facts,
                BuildSelection {
                    payload: Some(payload.into()),
                    ..Default::default()
                },
            )
        };
        for payload in ["uefi", "uefi-basic", "uefi-ui", "crabios"] {
            let error = select(0x8_0000, payload).unwrap_err();
            assert!(error.contains("0x80000-byte BIOS window"), "{error}");
        }
        let error = select(0x10_0000, "uefi-ui").unwrap_err();
        assert!(error.contains("graphical menu"), "{error}");
        let dense = select(0x10_0000, "uefi").unwrap();
        assert_eq!(
            dense.ffs_assembly().unwrap().stages[2].compression,
            fstart_core::Compression::Lzma
        );
        assert_ne!(
            reservations::<Gm965>(
                BoardFacts::new(
                    FlashLayout::X86Legacy(X86LegacyFlashLayout { size: 0x10_0000 }),
                    0x10_0000,
                ),
                false
            )
            .unwrap()
            .postcar
            .heap,
            0
        );
        let dense_halt = select(0x10_0000, "halt").unwrap();
        assert_eq!(
            dense_halt.ffs_assembly().unwrap().stages[2].compression,
            fstart_core::Compression::Lzma
        );
        let roomy = select(0x40_0000, "uefi-ui").unwrap();
        assert_eq!(
            roomy.ffs_assembly().unwrap().stages[2].compression,
            Gm965::RAMSTAGE_COMPRESSION
        );
        assert_eq!(
            reservations::<Gm965>(
                BoardFacts::new(
                    FlashLayout::X86Legacy(X86LegacyFlashLayout { size: 0x40_0000 }),
                    0x40_0000,
                ),
                false
            )
            .unwrap()
            .postcar
            .heap,
            0
        );
        assert!(select(0x8_0000, "halt").is_ok());

        // Board override takes precedence over both the size rule and platform default.
        let small_lz4_facts = FACTS.with_ramstage_compression(fstart_core::Compression::Lz4);
        let small_lz4 = resolve(small_lz4_facts, BuildSelection::default()).unwrap();
        assert_eq!(
            small_lz4.ffs_assembly().unwrap().stages[2].compression,
            fstart_core::Compression::Lz4
        );
        assert_eq!(
            reservations::<Gm965>(small_lz4_facts, false)
                .unwrap()
                .postcar
                .heap,
            0
        );
        let large_lzma_facts = BoardFacts::new(
            FlashLayout::X86Legacy(X86LegacyFlashLayout { size: 0x40_0000 }),
            0x40_0000,
        )
        .with_ramstage_compression(fstart_core::Compression::Lzma);
        let large_lzma = resolve(large_lzma_facts, BuildSelection::default()).unwrap();
        assert_eq!(
            large_lzma.ffs_assembly().unwrap().stages[2].compression,
            fstart_core::Compression::Lzma
        );
        assert_ne!(
            reservations::<Gm965>(large_lzma_facts, false)
                .unwrap()
                .postcar
                .heap,
            0
        );
    }

    #[test]
    fn baytrail_defaults_to_lzma_ramstage() {
        let facts = BoardFacts::new(
            fstart_core::FlashLayout::X86Legacy(fstart_core::X86LegacyFlashLayout {
                size: 0x20_0000,
            }),
            0x20_0000,
        );
        let plan = resolve_for::<crate::baytrail::Baytrail>(
            facts,
            4,
            false,
            BuildSelection::default(),
            Default::default(),
        )
        .unwrap();
        assert_eq!(
            plan.ffs_assembly().unwrap().stages[2].compression,
            fstart_core::Compression::Lzma
        );
        assert_ne!(
            reservations::<crate::baytrail::Baytrail>(facts, false)
                .unwrap()
                .postcar
                .heap,
            0
        );
    }

    #[test]
    fn protected_mode_rejects_uefi_as_unsupported_payload() {
        let protected = FACTS.with_protected_mode();
        for payload in ["uefi", "uefi-basic", "uefi-ui"] {
            let err = resolve_for::<I945>(
                protected,
                2,
                false,
                BuildSelection {
                    payload: Some(payload.into()),
                    ..Default::default()
                },
                Default::default(),
            )
            .unwrap_err();
            assert!(
                matches!(err, PlanError::UnsupportedPayload(ref msg) if msg.contains("long mode")),
                "{payload}: {err:?}"
            );
        }
        for payload in ["halt", "crabios"] {
            assert!(
                resolve_for::<I945>(
                    protected,
                    2,
                    false,
                    BuildSelection {
                        payload: Some(payload.into()),
                        ..Default::default()
                    },
                    Default::default(),
                )
                .is_ok(),
                "{payload}"
            );
        }
    }

    #[test]
    fn uefi_cli_profile_selects_capabilities_without_changing_hardware_geometry() {
        let select = |payload: &str| {
            resolve(
                FACTS,
                BuildSelection {
                    payload: Some(payload.into()),
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let full = select("uefi");
        let ui = select("uefi-ui");
        let basic = select("uefi-basic");
        assert_eq!(
            full.unit("ramstage").unwrap().features,
            ["bundle", "payload-uefi"]
        );
        assert_eq!(
            ui.unit("ramstage").unwrap().features,
            ["bundle", "payload-uefi-ui"]
        );
        assert_eq!(
            basic.unit("ramstage").unwrap().features,
            ["bundle", "payload-uefi-basic"]
        );
        assert_eq!(
            full.unit("ramstage").unwrap().linker_script,
            ui.unit("ramstage").unwrap().linker_script
        );
        assert_eq!(
            full.unit("ramstage").unwrap().linker_script,
            basic.unit("ramstage").unwrap().linker_script
        );
    }

    #[test]
    fn descriptor_mode_does_not_imply_a_slot_writer() {
        use fstart_image_build::slots::SlotLayoutKind;
        let flash =
            IntelIfdFlashLayout::new(ConstVec::new(DESCRIPTOR).push(DESCRIPTOR).push(Region {
                kind: Kind::Bios,
                offset: 0x100_0000,
                size: 0x100_0000,
            }));
        let facts = BoardFacts::new(fstart_core::FlashLayout::IntelIfd(flash), 0x200_0000);
        let plan = resolve_for::<crate::skylake_sp::SkylakeSpLewisburg>(
            facts,
            2,
            false,
            BuildSelection::default(),
            X86LinuxOptions::default(),
        )
        .unwrap();
        assert_eq!(plan.slot_support(), SlotSupport::FactoryOnly);
        assert_eq!(
            plan.place(SlotLayoutKind::RoAB).unwrap().slot_support(),
            SlotSupport::FactoryOnly
        );
        assert_eq!(
            resolve(FACTS, BuildSelection::default())
                .unwrap()
                .slot_support(),
            SlotSupport::RequiresLock
        );
    }

    #[test]
    fn bios_identity_and_capacity_follow_typed_ifd() {
        let res = reservations::<Gm965>(FACTS, false).unwrap();
        assert_eq!(res.firmware.base, 0xffe80000);
        assert_eq!(res.firmware.size, 0x180000);
        assert_eq!(res.bootblock.image, res.firmware);
        const LARGER_BIOS: IntelIfdFlashLayout =
            IntelIfdFlashLayout::new(ConstVec::new(DESCRIPTOR).push(DESCRIPTOR).push(Region {
                kind: Kind::Bios,
                offset: 0x200000,
                size: 0x200000,
            }));
        let changed = reservations::<Gm965>(
            BoardFacts::new(fstart_core::FlashLayout::IntelIfd(LARGER_BIOS), 0x400000),
            false,
        )
        .unwrap();
        assert_eq!(changed.firmware.base, 0xffe00000);
        assert_eq!(changed.bootblock.image, changed.firmware);
    }
    #[test]
    fn physical_ifd_capacity_is_independent_of_bootblock_rom_mtrr() {
        use fstart_image_build::{intel_plan::IntelStage, linker::resolved_intel};
        for (capacity, cache_base, cache_mask) in [
            (3 << 20, 0xffc0_0000u32, 0xffc0_0000u32),
            (32 << 20, 0xff00_0000, 0xff00_0000),
        ] {
            let flash = IntelIfdFlashLayout::with_geometry(
                fstart_core::memory::IfdVersion::V2,
                capacity,
                ConstVec::new(DESCRIPTOR).push(DESCRIPTOR).push(Region {
                    kind: Kind::Bios,
                    offset: capacity - (2 << 20),
                    size: 2 << 20,
                }),
            );
            let facts = BoardFacts::new(fstart_core::FlashLayout::IntelIfd(flash), capacity);
            let res = reservations::<Gm965>(facts, false).unwrap();
            assert_eq!(res.flash.size, u64::from(capacity));
            assert_eq!(res.firmware.size, 2 << 20);
            let script = resolved_intel(
                &res,
                IntelStage::Bootblock,
                false,
                fstart_core::Platform::X86_64,
                false,
            )
            .unwrap();
            assert!(script.contains(&format!(
                "_rom_mtrr_base = {cache_base:#x}; _rom_mtrr_mask = {cache_mask:#x};"
            )));
        }
    }

    #[test]
    fn legacy_cpu_packages_are_independent_of_the_chipset() {
        type MobileI945 = crate::i945::I945Ich7<SocketM>;
        type MobileGm965 = crate::gm965::Gm965Ich8<SocketM>;
        let atom = resolve_for::<I945>(
            FACTS,
            2,
            false,
            BuildSelection::default(),
            Default::default(),
        )
        .unwrap();
        let mobile = resolve_for::<MobileI945>(
            FACTS,
            2,
            false,
            BuildSelection::default(),
            Default::default(),
        )
        .unwrap();
        let gm = resolve_for::<MobileGm965>(
            FACTS,
            2,
            false,
            BuildSelection::default(),
            Default::default(),
        )
        .unwrap();
        assert!(
            microcode_files(&atom)
                .iter()
                .all(|file| file.contains("06-1c-"))
        );
        assert!(
            microcode_files(&mobile)
                .iter()
                .any(|file| file.contains("06-0e-"))
        );
        assert!(
            microcode_files(&mobile)
                .iter()
                .any(|file| file.contains("06-0f-"))
        );
        assert!(
            !microcode_files(&mobile)
                .iter()
                .any(|file| file.contains("06-1c-"))
        );
        assert_eq!(microcode_files(&mobile), microcode_files(&gm));
        let mobile_res = reservations::<MobileI945>(FACTS, false).unwrap();
        let gm_res = reservations::<MobileGm965>(FACTS, false).unwrap();
        assert_eq!(mobile_res.bootblock.writable, gm_res.bootblock.writable);
        assert_eq!(mobile_res.bootblock.writable.size, 0x8000);

        // X61's larger existing window is explicit CPU/CAR policy, not GM965 identity.
        let x61 = resolve(FACTS, BuildSelection::default()).unwrap();
        let x61_res = reservations::<Gm965>(FACTS, false).unwrap();
        assert_eq!(microcode_files(&x61), microcode_files(&gm));
        assert_eq!(x61_res.bootblock.writable.base, 0xfef0_0000);
        assert_eq!(x61_res.bootblock.writable.size, 0x80000);
        assert_eq!(x61_res.ramstage.image, gm_res.ramstage.image);
        assert_eq!(x61_res.ramstage.writable, gm_res.ramstage.writable);
    }

    #[cfg(feature = "bundle")]
    #[test]
    fn i945_runtime_cpu_driver_follows_the_package() {
        use crate::native::NativePlatform;
        use fstart_arch::x86::cpu::intel::{
            core2_cpu::Core2CpuDriver, pineview::PineviewCpuDriver,
        };
        // Type-check both runtime CPU drivers without executing MSR/I/O operations.
        fn cpu<P: NativePlatform<Cpu = C>, C>() {}
        cpu::<crate::i945::I945Ich7<SocketM>, Core2CpuDriver>();
        cpu::<I945, PineviewCpuDriver>();
    }

    #[test]
    fn i945_payload_ecam_matches_the_config_used_by_pciexbar_setup() {
        use fstart_driver_intel::{IntelNorthbridgeDriver, i945::IntelI945};
        static CONFIG: crate::i945::I945Ich7Platform = crate::i945::I945Ich7Config::new()
            .spd_addresses([0x50, 0, 0, 0])
            .variant(crate::i945::I945Variant::DesktopGc)
            .build();
        static CUSTOM: crate::i945::IntelI945Config = {
            let mut config = CONFIG.northbridge;
            config.ecam_base = 0xe000_0000;
            config
        };

        assert_eq!(CONFIG.northbridge.ecam_base, crate::i945::I945_ECAM_BASE);
        assert_eq!(CONFIG.northbridge.ecam_buses, 64);

        let default_root = IntelI945::new_from_config(&CONFIG.northbridge)
            .unwrap()
            .pci_root()
            .unwrap();
        assert_eq!(default_root.info().ecam_base, crate::i945::I945_ECAM_BASE);
        assert_eq!(default_root.info().bus_end, 63);

        let custom_root = IntelI945::new_from_config(&CUSTOM)
            .unwrap()
            .pci_root()
            .unwrap();
        assert_eq!(custom_root.info().ecam_base, 0xe000_0000);
    }

    #[test]
    fn legacy_transport_rejects_invalid_capacity() {
        for size in [0, 0x80001] {
            assert!(
                FlashTransport::X86Legacy(fstart_core::X86LegacyFlashLayout { size })
                    .decode()
                    .is_err()
            );
        }
    }

    #[test]
    fn pineview_pairing_reuses_family_reservations_with_real_car_delta() {
        let facts = BoardFacts::new(
            fstart_core::FlashLayout::X86Legacy(fstart_core::X86LegacyFlashLayout {
                size: 0x1000000,
            }),
            0x1000000,
        );
        let gm = reservations::<Gm965>(facts, false).unwrap();
        let plan = resolve_for::<Pineview>(
            facts,
            4,
            false,
            BuildSelection::default(),
            Default::default(),
        )
        .unwrap();
        let pineview = reservations::<Pineview>(facts, false).unwrap();
        assert_eq!(
            pineview.flash,
            Span {
                base: 0xff000000,
                size: 0x1000000
            }
        );
        assert_eq!(pineview.firmware, pineview.flash);
        assert_eq!(
            microcode_files(&plan),
            [
                "3rdparty/intel-microcode/intel-ucode/06-1c-02",
                "3rdparty/intel-microcode/intel-ucode/06-1c-0a"
            ]
        );
        assert_eq!(
            pineview.bootblock.writable.base,
            <Fcbga559 as LegacyCpu>::CAR_BASE
        );
        assert_eq!(
            pineview.bootblock.writable.size,
            <Fcbga559 as LegacyCpu>::CAR_SIZE
        );
        for role in [
            fstart_image_build::intel_plan::IntelStage::Postcar,
            fstart_image_build::intel_plan::IntelStage::Ramstage,
        ] {
            let (gm, pineview) = (gm.stage(role), pineview.stage(role));
            assert_eq!(
                (gm.image, gm.writable, gm.stack, gm.heap),
                (
                    pineview.image,
                    pineview.writable,
                    pineview.stack,
                    pineview.heap
                )
            );
        }
        assert_eq!(pineview.bootblock.image, pineview.firmware);
    }

    #[test]
    fn i945_pairing_reuses_family_reservations_with_real_car_delta() {
        let gm = reservations::<Gm965>(FACTS, false).unwrap();
        let facts = BoardFacts::new(
            fstart_core::FlashLayout::X86Legacy(fstart_core::X86LegacyFlashLayout {
                size: 0x80000,
            }),
            0x80000,
        );
        let plan = resolve_for::<I945>(
            facts,
            2,
            false,
            BuildSelection::default(),
            Default::default(),
        )
        .unwrap();
        let i945 = reservations::<I945>(facts, false).unwrap();
        assert_eq!(
            i945.flash,
            Span {
                base: 0xfff80000,
                size: 0x80000
            }
        );
        assert_eq!(i945.firmware, i945.flash);
        assert_eq!(
            microcode_files(&plan),
            [
                "3rdparty/intel-microcode/intel-ucode/06-1c-02",
                "3rdparty/intel-microcode/intel-ucode/06-1c-0a"
            ]
        );
        assert!(matches!(
            plan.flash_layout().unwrap().decode().unwrap(),
            fstart_core::FlashLayout::X86Legacy(fstart_core::X86LegacyFlashLayout {
                size: 0x80000
            })
        ));
        assert_eq!(
            i945.bootblock.writable.base,
            <Socket441 as LegacyCpu>::CAR_BASE
        );
        assert_eq!(
            i945.bootblock.writable.size,
            <Socket441 as LegacyCpu>::CAR_SIZE
        );
        for role in [
            fstart_image_build::intel_plan::IntelStage::Postcar,
            fstart_image_build::intel_plan::IntelStage::Ramstage,
        ] {
            let (gm, i945) = (gm.stage(role), i945.stage(role));
            assert_eq!(
                (gm.image, gm.writable, gm.stack, gm.heap),
                (i945.image, i945.writable, i945.stack, i945.heap)
            );
        }
        assert_eq!(i945.bootblock.image, i945.firmware);
    }
    #[test]
    fn legacy_windows_leave_16_to_64_mib_clear_and_fit_96_mib() {
        // FACTS has the larger LZMA postcar.
        let res = reservations::<I945>(FACTS, false).unwrap();
        assert_ne!(res.postcar.heap, 0);
        let end = |span: Span| span.base + span.size;
        let spans = [
            res.postcar.image,
            res.postcar.writable,
            res.ramstage.image,
            res.ramstage.writable,
            res.store,
        ];
        assert!(spans[0].base >= 0x400_0000);
        assert!(spans.windows(2).all(|pair| end(pair[0]) <= pair[1].base));
        assert!(end(res.store) + crate::facts::DEFERRED_BUFFER_SIZE <= 0x600_0000);
    }

    #[test]
    fn haswell_windows_leave_linux_default_kernel_range_clear() {
        let res = reservations::<crate::haswell::HaswellUlt>(FACTS, false).unwrap();
        let linux_start = 0x100_0000u64;
        let linux_end = 0x800_0000u64;
        for span in [
            res.postcar.image,
            res.postcar.writable,
            res.ramstage.image,
            res.ramstage.writable,
            res.store,
        ] {
            let end = span.base + span.size;
            assert!(
                end <= linux_start || span.base >= linux_end,
                "window {:#x}..{:#x} overlaps [16 MiB, 128 MiB)",
                span.base,
                end
            );
        }
    }
}
