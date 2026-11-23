//! Concrete Allwinner sunxi plans: an SRAM SPL plus a DRAM mainstage.
//!
//! Policy values are copied verbatim from the retired per-board `BoardConfig`
//! builders; only the build-policy boundary moved into shared platform code.
//! Hardware flows and the eGON finalizer contract are unchanged.
extern crate std;
use crate::facts::{BoardFacts, SunxiBoardFacts, SunxiEmulator, SunxiSoc};
use fstart_core::layout::RegionKind as LayoutKind;
use fstart_core::{
    BoardBuildPolicy, BoardConfig, Compression, FdtSource, FirmwareConfig, MemoryMap, MemoryRegion,
    PayloadConfig, PayloadKind, Platform, RegionKind, RunsFrom, StageBuildConfig, StageConfig,
    StageLayout, default_security_config, hstr, hvec,
};
use fstart_image_build::{
    build_plan::{
        BootImageFormat, BootstrapRole, BuildPlan, CargoTarget, CompilationUnit,
        FfsAssembly as Assembly, ImageStep, InputFile, UnitOutput,
    },
    linker::resolved_ram_stage,
    plan::{BuildSelection, HostPlan, NoOptions, PlanError, ResolvedPlan, Span},
    run::{RunArtifact, RunMedia, RunRecipe},
};
use std::{
    collections::BTreeMap,
    string::{String, ToString},
    vec,
    vec::Vec,
};

/// Sunxi physical DRAM window. The controller detects the populated size live.
pub const DRAM_BASE: u64 = 0x4000_0000;
pub const DRAM_END: u64 = 0x8000_0000;
/// DRAM destination shared by every sunxi mainstage; the handoff buffer sits
/// one page below it.
pub const MAINSTAGE_LOAD_ADDR: u64 = 0x4100_0000;
pub const HANDOFF_ADDR: u64 = 0x40ff_f000;
pub const BOOTBLOCK_STACK_SIZE: u32 = 0x1000;
pub const MAINSTAGE_STACK_SIZE: u32 = 0x10000;
/// DRAM mainstage heap for the bump allocator. The linux mainstage path
/// installs its load policy and opens the FFS directory through heap
/// (`Vec`/`Box` in `fstart-stage`), so a zero heap fails the boot with
/// `invalid mainstage memory policy`. Sized to the repo's linux-payload
/// precedent; the manifest buffer dominates and stays well below this.
pub const MAINSTAGE_HEAP_SIZE: u32 = 256 * 1024;

mod boot_tests;

/// Conventional platform export consumed by the generic fbuild runner.
pub struct Plan<B>(core::marker::PhantomData<B>);
impl<B: SunxiBoardFacts> HostPlan<B> for Plan<B> {
    type Options = NoOptions;

    fn resolve(selection: BuildSelection, _: NoOptions) -> Result<ResolvedPlan, PlanError> {
        resolve(B::FACTS, selection)
    }
}

impl<B: SunxiBoardFacts> fstart_image_build::acpi::HostAcpi<B> for Plan<B> {
    fn acpi_baselines(_base: u64) -> Result<fstart_image_build::acpi::AcpiOutcome, String> {
        Ok(fstart_image_build::acpi::AcpiOutcome::NotApplicable {
            reason: "device-tree platform".into(),
        })
    }
}

struct SocPolicy {
    platform: Platform,
    target: &'static str,
    bundle_bootblock: &'static str,
    bundle_main: &'static str,
}

fn policy(soc: SunxiSoc) -> SocPolicy {
    match soc {
        SunxiSoc::A20 | SunxiSoc::H3 => SocPolicy {
            platform: Platform::Armv7,
            target: "armv7a-none-eabi",
            bundle_bootblock: "bundle-armv7-bootblock",
            bundle_main: "bundle-armv7-main",
        },
        SunxiSoc::H5 => SocPolicy {
            platform: Platform::Aarch64,
            target: "aarch64-unknown-none",
            bundle_bootblock: "bundle-aarch64-bootblock",
            bundle_main: "bundle-aarch64-main",
        },
        SunxiSoc::D1 => SocPolicy {
            platform: Platform::Riscv64,
            target: "riscv64gc-unknown-none-elf",
            bundle_bootblock: "bundle-riscv64-bootblock",
            bundle_main: "bundle-riscv64-main",
        },
    }
}

/// Shared board geometry as the retired builders declared it: two memory
/// regions, an SRAM SPL loading the DRAM mainstage, no compression. The
/// DRAM mainstage reserves heap (see MAINSTAGE_HEAP_SIZE); the SPL stays
/// heapless.
fn board_config(
    facts: BoardFacts,
    policy: &SocPolicy,
    payload: &Option<PayloadConfig>,
) -> BoardConfig {
    BoardConfig {
        name: hstr("sunxi"),
        platform: policy.platform,
        memory: MemoryMap {
            regions: hvec([
                MemoryRegion {
                    name: hstr("sram"),
                    base: facts.sram_base,
                    size: facts.sram_size,
                    kind: RegionKind::Ram,
                },
                MemoryRegion {
                    name: hstr("dram"),
                    base: DRAM_BASE,
                    size: facts.dram_size,
                    kind: RegionKind::Ram,
                },
            ]),
            flash_layout: None,
            car: None,
        },
        stages: StageLayout::MultiStage(hvec([
            StageConfig {
                name: hstr("bootblock"),
                build: StageBuildConfig {
                    load_next_stage: Some(hstr("main")),
                    ..StageBuildConfig::default()
                },
                load_addr: facts.sram_base,
                stack_size: BOOTBLOCK_STACK_SIZE,
                heap_size: None,
                runs_from: RunsFrom::Ram,
                compression: Compression::None,
                data_addr: None,
            },
            StageConfig {
                name: hstr("main"),
                build: StageBuildConfig {
                    verify_firmware: true,
                    payload: true,
                    fdt: true,
                    ..StageBuildConfig::default()
                },
                load_addr: MAINSTAGE_LOAD_ADDR,
                stack_size: MAINSTAGE_STACK_SIZE,
                heap_size: Some(MAINSTAGE_HEAP_SIZE),
                runs_from: RunsFrom::Ram,
                compression: crate::compression::MAIN_STAGE,
                data_addr: None,
            },
        ])),
        security: default_security_config(),
        payload: payload.clone(),
        microcode: None,
        data_assets: Default::default(),
        file_assets: Default::default(),
        full_flash_image: false,
        build: BoardBuildPolicy::default(),
        acpi: None,
        smbios: None,
        smm: None,
        boot_hart_id: 0,
    }
}

fn payload_config(facts: BoardFacts, kind: PayloadKind) -> PayloadConfig {
    PayloadConfig {
        kind,
        kernel_file: None,
        kernel_load_addr: (kind == PayloadKind::LinuxBoot).then_some(facts.kernel_load_addr),
        x86_zero_page_addr: None,
        fdt: FdtSource::Override(hstr(facts.dtb)),
        dtb_addr: Some(facts.dtb_addr),
        src_dtb_addr: None,
        bootargs: Some(hstr(facts.bootargs)),
        print_x86_mtrrs: false,
        compression: crate::compression::PAYLOAD,
        firmware: facts.firmware.map(|firmware| FirmwareConfig {
            kind: firmware.kind,
            file: hstr(firmware.file),
            load_addr: firmware.load_addr,
        }),
        fit_file: None,
        fit_config: None,
        fit_parse: None,
    }
}

fn unit(
    name: &str,
    features: &[&str],
    policy: &SocPolicy,
    linker_script: String,
    output: UnitOutput,
) -> CompilationUnit {
    CompilationUnit {
        name: name.into(),
        cargo_target: CargoTarget::BoardBinary,
        target: policy.target.into(),
        features: features.iter().map(|&f| f.into()).collect(),
        build_std: Some("core,alloc".into()),
        rustflags: vec![
            "-Zub-checks=no".into(),
            "--cfg".into(),
            "sha1_backend=\"soft\"".into(),
            "--cfg".into(),
            "sha2_backend=\"soft\"".into(),
            "--cfg".into(),
            "sha2_backend_soft=\"compact\"".into(),
        ],
        release_only: false,
        linker_script: Some(linker_script),
        environment_values: BTreeMap::new(),
        bindings: vec![],
        file_bindings: vec![],
        board_features: vec![],
        output,
    }
}

/// How `emulator` runs the image.
fn run(emulator: SunxiEmulator, facts: &BoardFacts) -> Result<RunRecipe, String> {
    match emulator {
        SunxiEmulator::OrangePiPc if facts.soc != SunxiSoc::H3 => {
            Err("QEMU's orangepi-pc machine is an H3 board".into())
        }
        // The H3 BROM reads the eGON image from SD byte 0x2000.
        SunxiEmulator::OrangePiPc => Ok(RunRecipe {
            qemu: "qemu-system-arm".into(),
            machine: "orangepi-pc".into(),
            cpu: None,
            accel_kvm: false,
            memory: Some(std::format!("{}M", boot_tests::ORANGEPI_PC_DRAM_MIB)),
            smp: None,
            nographic: true,
            media: vec![RunMedia::SdCard {
                artifact: RunArtifact::Step(ImageStep::FFS.into()),
                offset: 8 * 1024,
                size: 32 * 1024 * 1024,
            }],
            devices: vec![],
            args: vec![],
            disk: None,
            tpm: None,
            tests: boot_tests::orangepi_pc(facts),
        }),
    }
}

pub fn resolve(facts: BoardFacts, selection: BuildSelection) -> Result<BuildPlan, PlanError> {
    selection.reject_debug()?;
    let payload = selection.payload.unwrap_or_else(|| "halt".into());
    if !matches!(payload.as_str(), "halt" | "linux" | "uefi") {
        return Err(PlanError::unsupported_payload(
            "sunxi supports halt, direct Linux, and 64-bit UEFI payloads",
        ));
    }
    if payload == "linux" && matches!(facts.soc, SunxiSoc::D1) {
        return Err(PlanError::unsupported_payload(
            "D1 mainstage is halt-only; no D1 Linux launcher exists",
        ));
    }
    if payload == "uefi" && !matches!(facts.soc, SunxiSoc::H5) {
        return Err(PlanError::unsupported_payload(
            "sunxi UEFI (CrabEFI) currently supports 64-bit H5 boards only",
        ));
    }
    let dram_end = DRAM_BASE
        .checked_add(facts.dram_size)
        .ok_or("DRAM window overflows")?;
    // Declared DRAM always starts at the fixed base; the linker sizes the
    // mainstage window from its actual end.
    if facts.dram_size == 0 || dram_end > DRAM_END || dram_end <= MAINSTAGE_LOAD_ADDR {
        return Err("sunxi DRAM must cover the fixed mainstage window".into());
    }
    let linux = payload == "linux";
    let uefi = payload == "uefi";
    let policy = policy(facts.soc);
    let payload_config = match payload.as_str() {
        "linux" => Some(payload_config(facts, PayloadKind::LinuxBoot)),
        "uefi" => Some(payload_config(facts, PayloadKind::UefiPayload)),
        _ => None,
    };
    let config = board_config(facts, &policy, &payload_config);

    let sram = Span {
        base: facts.sram_base,
        size: facts.sram_size,
    };
    let boot_descriptor = fstart_image_build::layout::EncodedLayout::encode(
        0,
        &[
            sram.region(LayoutKind::Image),
            sram.region(LayoutKind::Writable),
        ],
    )
    .map_err(|e| e.to_string())?;
    let bootblock = resolved_ram_stage(
        &config,
        "bootblock",
        &boot_descriptor,
        BootImageFormat::AllwinnerEgon,
    )?;

    let main_window = Span {
        base: MAINSTAGE_LOAD_ADDR,
        size: dram_end
            .checked_sub(MAINSTAGE_LOAD_ADDR)
            .ok_or("mainstage load address is outside DRAM")?,
    };
    let handoff = Span {
        base: HANDOFF_ADDR,
        size: fstart_core::handoff::HANDOFF_MAX_SIZE as u64,
    };
    let main_descriptor = fstart_image_build::layout::EncodedLayout::encode(
        1,
        &[
            main_window.region(LayoutKind::Image),
            main_window.region(LayoutKind::Writable),
            handoff.region(LayoutKind::Reserved),
        ],
    )
    .map_err(|e| e.to_string())?;
    let main = resolved_ram_stage(
        &config,
        "main",
        &main_descriptor,
        BootImageFormat::AllwinnerEgon,
    )?;

    let StageLayout::MultiStage(stages) = config.stages.clone() else {
        return Err("sunxi plans always carry both stages".into());
    };
    let assembly = Assembly {
        platform: policy.platform,
        memory: vec![
            MemoryRegion {
                name: hstr("sram"),
                base: facts.sram_base,
                size: facts.sram_size,
                kind: RegionKind::Ram,
            },
            MemoryRegion {
                name: hstr("dram"),
                base: DRAM_BASE,
                size: facts.dram_size,
                kind: RegionKind::Ram,
            },
        ],
        flash: None,
        // The eGON finalizer patches the SPL bootstrap pin from the named
        // mainstage descriptor; the SPL itself carries no directory role.
        bootstrap: vec![("main".into(), BootstrapRole::Mainstage)],
        stages: StageLayout::MultiStage(stages),
        security: default_security_config(),
        payload: payload_config,
        microcode: None,
        data_assets: vec![],
        file_assets: vec![],
        smm: None,
        full_flash_image: false,
        boot_image_format: BootImageFormat::AllwinnerEgon,
        boot_hart_id: 0,
        build: BoardBuildPolicy::default(),
        fw_version: 0,
        security_version: 0,
        rw_slot: false,
        omit_stages: vec![],
        image_family: None,
    };
    let mut inputs = Vec::new();
    if linux {
        // The kernel must not overlap the DTB scratch address; the assembler
        // loads both blobs verbatim at these fixed addresses.
        let kernel_capacity = facts
            .dtb_addr
            .checked_sub(facts.kernel_load_addr)
            .ok_or("kernel window underflows the DTB address")?;
        inputs.push(InputFile {
            name: "kernel".into(),
            default: None,
            capacity: kernel_capacity,
        });
    }
    if linux || uefi {
        if let Some(firmware) = facts.firmware {
            inputs.push(InputFile {
                name: "firmware".into(),
                default: Some(firmware.file.into()),
                // CLI validation bound only; the assembler packs the actual
                // file bytes at the configured load address.
                capacity: 0x10_0000,
            });
        }
        inputs.push(InputFile {
            name: Assembly::DTB.into(),
            default: Some(facts.dtb.into()),
            // CLI validation bound only, like the firmware's.
            capacity: 0x10_0000,
        });
    }
    let bootblock_output = UnitOutput::Executable {
        expectations: bootblock.expectations,
        load_address: bootblock.memory.base,
        flat_capacity: bootblock.memory.size,
    };
    let main_output = UnitOutput::Executable {
        expectations: main.expectations,
        load_address: main.memory.base,
        flat_capacity: main.memory.size,
    };
    let mut main_features = vec![policy.bundle_main];
    if linux {
        main_features.push("payload-linux");
    } else if uefi {
        main_features.push("payload-uefi");
    }
    let plan = BuildPlan {
        options: Default::default(),
        update: None,
        ab_supported: false,
        payload: payload.clone(),
        units: vec![
            unit(
                "bootblock",
                &[policy.bundle_bootblock],
                &policy,
                bootblock.linker_script,
                bootblock_output,
            ),
            unit(
                "main",
                &main_features,
                &policy,
                main.linker_script,
                main_output,
            ),
        ],
        stages: vec!["bootblock".into(), "main".into()],
        platform: assembly.platform,
        images: vec![assembly.into()],
        run: facts
            .emulator
            .map(|emulator| run(emulator, &facts))
            .transpose()?,
        inputs,
    };
    plan.order()?;
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::SunxiFirmware;
    use fstart_core::FirmwareKind;

    const BANANAPI: BoardFacts = BoardFacts {
        soc: SunxiSoc::A20,
        sram_base: 0,
        sram_size: 0x8000,
        dram_size: 0x4000_0000,
        kernel_load_addr: 0x4200_0000,
        dtb: "sun7i-a20-bananapi.dtb",
        dtb_addr: 0x4300_0000,
        bootargs: "earlycon console=ttyS0,115200",
        firmware: None,
        emulator: None,
    };
    const ORANGEPI_PC2: BoardFacts = BoardFacts {
        soc: SunxiSoc::H5,
        sram_base: 0x0001_0000,
        sram_size: 0x8000,
        dram_size: 0x4000_0000,
        kernel_load_addr: 0x4a00_0000,
        dtb: "sun50i-h5-orangepi-pc2.dtb",
        dtb_addr: 0x4b00_0000,
        bootargs: "earlycon console=ttyS0,115200",
        firmware: Some(SunxiFirmware {
            kind: FirmwareKind::ArmTrustedFirmware,
            file: "bl31-sun50i-a64.bin",
            load_addr: 0x0004_4000,
        }),
        emulator: None,
    };

    fn select(payload: &str) -> BuildSelection {
        BuildSelection {
            payload: Some(payload.into()),
            ..Default::default()
        }
    }

    #[test]
    fn linux_plan_preserves_the_legacy_two_stage_geometry() {
        let plan = resolve(BANANAPI, select("linux")).unwrap();
        assert_eq!(plan.payload, "linux");
        assert_eq!(
            plan.stages,
            vec!["bootblock".to_string(), "main".to_string()]
        );
        let bootblock = plan.unit("bootblock").unwrap();
        assert_eq!(bootblock.target, "armv7a-none-eabi");
        assert_eq!(bootblock.features, ["bundle-armv7-bootblock"]);
        let main = plan.unit("main").unwrap();
        assert_eq!(main.features, ["bundle-armv7-main", "payload-linux"]);
        for unit in &plan.units {
            assert_eq!(unit.build_std.as_deref(), Some("core,alloc"));
        }
        let UnitOutput::Executable {
            load_address,
            flat_capacity,
            ..
        } = &main.output
        else {
            panic!("main is not executable")
        };
        assert_eq!(
            (*load_address, *flat_capacity),
            (MAINSTAGE_LOAD_ADDR, 0x8000_0000 - MAINSTAGE_LOAD_ADDR)
        );
        let assembly = plan.ffs_assembly().unwrap();
        assert_eq!(assembly.platform, Platform::Armv7);
        assert_eq!(assembly.boot_image_format, BootImageFormat::AllwinnerEgon);
        assert!(!assembly.full_flash_image);
        assert!(matches!(
            assembly.bootstrap.as_slice(),
            [(name, BootstrapRole::Mainstage)] if name == "main"
        ));
        let StageLayout::MultiStage(stages) = &assembly.stages else {
            panic!("sunxi assembly is not multistage")
        };
        assert_eq!(stages[0].load_addr, 0);
        assert_eq!(stages[0].stack_size, BOOTBLOCK_STACK_SIZE);
        assert_eq!(stages[1].load_addr, MAINSTAGE_LOAD_ADDR);
        assert_eq!(stages[1].stack_size, MAINSTAGE_STACK_SIZE);
        assert!(stages.iter().all(|s| s.compression == Compression::None));
        let payload = assembly.payload.as_ref().unwrap();
        assert_eq!(payload.kernel_load_addr, Some(0x4200_0000));
        assert_eq!(payload.dtb_addr, Some(0x4300_0000));
        assert!(payload.firmware.is_none());
        assert_eq!(plan.inputs.len(), 2);
        assert_eq!(plan.inputs[0].name, "kernel");
        assert_eq!(plan.inputs[0].capacity, 0x100_0000);
        assert_eq!(plan.inputs[1].name, Assembly::DTB);
        assert_eq!(
            plan.inputs[1].default.as_deref(),
            Some("sun7i-a20-bananapi.dtb")
        );
    }

    #[test]
    fn halt_has_no_payload_or_inputs_and_d1_rejects_linux() {
        let plan = resolve(BANANAPI, select("halt")).unwrap();
        assert!(plan.ffs_assembly().unwrap().payload.is_none());
        assert!(plan.inputs.is_empty());
        assert_eq!(plan.unit("main").unwrap().features, ["bundle-armv7-main"]);
        let dock = BoardFacts {
            soc: SunxiSoc::D1,
            sram_base: 0x0002_0000,
            sram_size: 0x2_0000,
            dram_size: 0x2000_0000,
            ..BANANAPI
        };
        let halt = resolve(dock, select("halt")).unwrap();
        assert_eq!(
            halt.unit("bootblock").unwrap().target,
            "riscv64gc-unknown-none-elf"
        );
        let d1_linux = resolve(dock, select("linux")).unwrap_err();
        assert!(d1_linux.is_unsupported_payload());
        assert!(d1_linux.message().contains("halt-only"));
        let uefi = resolve(BANANAPI, select("uefi")).unwrap_err();
        assert!(uefi.is_unsupported_payload());
        assert!(uefi.message().contains("UEFI"));
    }

    #[test]
    fn h5_uefi_plan_packages_bl31_and_dtb() {
        let plan = resolve(ORANGEPI_PC2, select("uefi")).unwrap();
        assert_eq!(plan.payload, "uefi");
        assert_eq!(
            plan.unit("main").unwrap().features,
            ["bundle-aarch64-main", "payload-uefi"]
        );
        let payload = plan.ffs_assembly().unwrap().payload.as_ref().unwrap();
        assert_eq!(payload.kind, PayloadKind::UefiPayload);
        assert!(payload.kernel_load_addr.is_none());
        assert_eq!(payload.dtb_addr, Some(0x4b00_0000));
        let firmware = payload.firmware.as_ref().unwrap();
        assert_eq!(firmware.load_addr, 0x0004_4000);
        assert_eq!(plan.inputs.len(), 2);
        assert_eq!(plan.inputs[0].name, "firmware");
        assert_eq!(plan.inputs[1].name, Assembly::DTB);
    }

    #[test]
    fn h5_firmware_and_h3_qemu_machine_follow_the_legacy_boards() {
        let plan = resolve(ORANGEPI_PC2, select("linux")).unwrap();
        assert_eq!(
            plan.unit("bootblock").unwrap().target,
            "aarch64-unknown-none"
        );
        assert_eq!(
            plan.unit("main").unwrap().features,
            ["bundle-aarch64-main", "payload-linux"]
        );
        let payload = plan.ffs_assembly().unwrap().payload.as_ref().unwrap();
        let firmware = payload.firmware.as_ref().unwrap();
        assert_eq!(firmware.load_addr, 0x0004_4000);
        assert_eq!(firmware.file.as_str(), "bl31-sun50i-a64.bin");
        assert_eq!(payload.kernel_load_addr, Some(0x4a00_0000));
        assert_eq!(payload.dtb_addr, Some(0x4b00_0000));
        assert_eq!(plan.inputs.len(), 3);
        assert_eq!(plan.inputs[1].name, "firmware");
        let r1 = BoardFacts {
            soc: SunxiSoc::H3,
            dram_size: 0x1000_0000,
            emulator: Some(SunxiEmulator::OrangePiPc),
            ..BANANAPI
        };
        let plan = resolve(r1, select("halt")).unwrap();
        assert_eq!(plan.run.as_ref().unwrap().machine, "orangepi-pc");
        assert_eq!(plan.unit("main").unwrap().features, ["bundle-armv7-main"]);
        let UnitOutput::Executable { flat_capacity, .. } = &plan.unit("main").unwrap().output
        else {
            panic!("main is not executable")
        };
        assert_eq!(*flat_capacity, 0x5000_0000 - MAINSTAGE_LOAD_ADDR);
    }
}
