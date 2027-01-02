extern crate std;
use crate::facts::{AspeedBoardFacts, AspeedEmulator, AspeedSoc, BoardFacts};
use crate::layout::{FIRMWARE_WINDOW_SIZE, FLASH_BASE, FLASH_CONSOLE, FLASH_CONSOLE_SIZE, Layout};
use fstart_core::layout::RegionKind as Kind;
use fstart_core::*;
use fstart_image_build::{
    build_plan::{
        BootImageFormat, BootstrapRole, BuildPlan, CompilationUnit, FfsAssembly as Assembly,
        FfsStage, ImageOperation, ImageStep, InputFile, StageUnit, UnitOutput,
    },
    layout::EncodedLayout,
    linker::{RamStage, Xip, resolved_ram_stage},
    plan::{BuildSelection, HostPlan, NoOptions, PlanError, ResolvedPlan, Span},
    run::{RunArtifact, RunMedia, RunRecipe},
    xip_flash::XipFlashAssembly,
};
use std::{
    boxed::Box,
    format,
    string::{String, ToString},
    vec,
    vec::Vec,
};

const FLASH_STEP: &str = "flash";

/// On-chip SRAM below the boot timestamp table.
const fn stage_sram(layout: &Layout) -> Span {
    Span {
        base: layout.sram_base,
        size: layout.timestamps() - layout.sram_base,
    }
}
/// The bootblock authenticates the FFS root (ECDSA P-384) on this stack.
pub const STACK_SIZE: u64 = 0x4000;
pub const HEAP_SIZE: u64 = 0x1000;
pub const MAIN_STACK_SIZE: u32 = 0x1_0000;
/// Holds the up to 1 MiB of tables of the payload's misa77 decoder.
pub const MAIN_HEAP_SIZE: u32 = 0x14_0000;

pub struct Plan<B>(core::marker::PhantomData<B>);
impl<B: AspeedBoardFacts> HostPlan<B> for Plan<B> {
    type Options = NoOptions;

    fn resolve(selection: BuildSelection, _: NoOptions) -> Result<ResolvedPlan, PlanError> {
        resolve(B::FACTS, selection)
    }
}

impl<B: AspeedBoardFacts> fstart_image_build::acpi::HostAcpi<B> for Plan<B> {
    fn acpi_baselines(_base: u64) -> Result<fstart_image_build::acpi::AcpiOutcome, String> {
        Ok(fstart_image_build::acpi::AcpiOutcome::NotApplicable {
            reason: "BMC platform".into(),
        })
    }
}

pub fn resolve(facts: BoardFacts, selection: BuildSelection) -> Result<BuildPlan, PlanError> {
    let mut flash_console = false;
    for option in &selection.debug {
        match option.as_str() {
            "flash-console" => flash_console = true,
            other => return Err(format!("ASPEED platforms have no debug option '{other}'").into()),
        }
    }
    let payload = selection.payload.unwrap_or_else(|| "halt".into());
    let elf = match payload.as_str() {
        "halt" => false,
        "elf" => true,
        _ => {
            return Err(PlanError::unsupported_payload(
                "the ASPEED main stage boots halt or a bare ELF",
            ));
        }
    };
    let (bundle, platform) = match facts.soc {
        AspeedSoc::Ast2400 | AspeedSoc::Ast1250 => ("ast2400", Platform::Armv5te),
        AspeedSoc::Ast2500 => ("ast2500", Platform::Armv5te),
        AspeedSoc::Ast2600 => ("ast2600", Platform::Armv7),
    };
    let soc = facts.soc.layout();
    if facts.flash_size < FIRMWARE_WINDOW_SIZE {
        return Err("the boot flash must cover the 16 MiB firmware window".into());
    }
    let flash = Span {
        base: FLASH_BASE,
        size: facts.flash_size,
    };
    // The bootblock lies where 3 address bytes reach, the rest of the image may
    // go on behind that.
    let image = Span {
        base: FLASH_BASE,
        size: FIRMWARE_WINDOW_SIZE,
    };
    let firmware = Span {
        base: FLASH_BASE,
        size: soc.flash_window.min(facts.flash_size),
    };
    let writable = stage_sram(soc);
    let stack = Span {
        base: writable.end()? - STACK_SIZE,
        size: STACK_SIZE,
    };
    let heap = Span {
        base: stack.base - HEAP_SIZE,
        size: HEAP_SIZE,
    };
    let layout = Xip {
        platform,
        boot_image_format: BootImageFormat::AspeedSpi,
        boot_hart_id: 0,
        image,
        execution: None,
        writable,
        heap,
        stack,
        descriptor: EncodedLayout::encode(
            0,
            &[
                image.region(Kind::Image),
                writable.region(Kind::Writable),
                stack.region(Kind::Stack),
                heap.region(Kind::Heap),
                flash.region(Kind::Flash),
                firmware.region(Kind::Firmware),
            ],
        )
        .map_err(|e| e.to_string())?,
    };
    let stages = vec![
        FfsStage {
            name: "bootblock".into(),
            load_addr: image.base,
            compression: fstart_core::ffs::Compression::None,
            external: false,
            xip: false,
            load_next_stage: Some("main".into()),
        },
        FfsStage {
            name: "main".into(),
            load_addr: soc.main_stage_base,
            compression: fstart_core::ffs::Compression::None,
            external: false,
            xip: false,
            load_next_stage: None,
        },
    ];
    let main = main_stage(bundle, platform, soc)?;
    let assembly = Assembly {
        platform,
        bootstrap: vec![("main".into(), BootstrapRole::Mainstage)],
        stages,
        security: default_security_config(),
        payload: elf.then(|| fstart_core::elf_payload(crate::layout::PAYLOAD_COMPRESSION)),
        microcode: None,
        data_assets: vec![],
        file_assets: vec![],
        file_alignments: vec![],
        smm: None,
        fsp: None,
        boot_image_format: BootImageFormat::AspeedSpi,
        build: BoardBuildPolicy {
            reserved_regions: if flash_console {
                hvec([fstart_core::board::ReservedFlashRegion {
                    name: hstr("console"),
                    offset: FLASH_CONSOLE as u32,
                    size: FLASH_CONSOLE_SIZE as u32,
                }])
            } else {
                Default::default()
            },
            firmware_image: FirmwareImagePolicy::memory_mapped(firmware.base, firmware.size),
            ..Default::default()
        },
    };
    let flash_step = ImageStep::new(
        FLASH_STEP,
        ImageOperation::XipFlash(Box::new(XipFlashAssembly {
            ffs: ImageStep::FFS.into(),
            stage_unit: "bootblock".into(),
            flash,
            firmware,
        })),
    );
    // The payload ELF, as loaded: it goes below the main stage, and so do its
    // stored bytes. The assembler enforces that those fit the flash.
    let inputs: Vec<InputFile> = if elf {
        vec![InputFile {
            name: "kernel".into(),
            default: None,
            capacity: soc.handoff_addr - soc.dram_base,
        }]
    } else {
        vec![]
    };
    let debug = &["flash-console"][..usize::from(flash_console)];
    let bootblock_features = [&[format!("bundle-{bundle}")][..], &strings(debug)].concat();
    let main_features = [
        &[format!("bundle-{bundle}")][..],
        &strings(&["payload-elf"][..usize::from(elf)]),
        &strings(debug),
    ]
    .concat();
    let plan = BuildPlan {
        options: Default::default(),
        payload,
        units: vec![
            unit(
                "bootblock",
                platform,
                &bootblock_features,
                fstart_image_build::linker::resolved_xip(&layout)?,
                UnitOutput::Executable {
                    expectations: layout.elf_expectations()?,
                    load_address: image.base,
                    flat_capacity: image.size,
                },
            ),
            unit(
                "main",
                platform,
                &main_features,
                main.linker_script,
                UnitOutput::Executable {
                    expectations: main.expectations,
                    load_address: main.memory.base,
                    flat_capacity: main.memory.size,
                },
            ),
        ],
        stages: vec!["bootblock".into(), "main".into()],
        platform: assembly.platform,
        images: vec![assembly.into(), flash_step],
        run: facts
            .emulator
            .map(|emulator| run(emulator, &facts))
            .transpose()?,
        inputs,
    };
    plan.validate()?;
    Ok(plan)
}

fn main_stage(
    name: &str,
    platform: Platform,
    soc: &Layout,
) -> Result<fstart_image_build::linker::ResolvedRamStage, String> {
    let window = Span {
        base: soc.main_stage_base,
        size: soc.main_stage_size,
    };
    let handoff = Span {
        base: soc.handoff_addr,
        size: fstart_core::handoff::HANDOFF_MAX_SIZE as u64,
    };
    let descriptor = EncodedLayout::encode(
        1,
        &[
            window.region(Kind::Image),
            window.region(Kind::Writable),
            handoff.region(Kind::Reserved),
        ],
    )
    .map_err(|e| e.to_string())?;
    resolved_ram_stage(&RamStage {
        board: name,
        platform,
        boot_hart_id: 0,
        window,
        stack_size: MAIN_STACK_SIZE.into(),
        heap_size: MAIN_HEAP_SIZE.into(),
        egon_head: false,
        descriptor: &descriptor,
    })
}

fn run(emulator: AspeedEmulator, facts: &BoardFacts) -> Result<RunRecipe, String> {
    let machine = match emulator {
        AspeedEmulator::PalmettoBmc => "palmetto-bmc",
        AspeedEmulator::Ast2500Evb => "ast2500-evb",
        AspeedEmulator::Ast2600Evb => "ast2600-evb",
    };
    let model = match facts.flash_size {
        0x200_0000 => "n25q256a",
        0x400_0000 => "mt25ql512ab",
        size => {
            return Err(format!(
                "no QEMU {machine} flash model for a {size:#x}-byte CE0 flash"
            ));
        }
    };
    Ok(RunRecipe {
        qemu: "qemu-system-arm".into(),
        machine: format!("{machine},execute-in-place=on,fmc-model={model}"),
        cpu: None,
        accel_kvm: false,
        memory: None,
        smp: None,
        nographic: true,
        media: vec![RunMedia::Mtd {
            artifact: RunArtifact::Step(FLASH_STEP.into()),
        }],
        devices: vec![],
        args: vec!["-no-reboot".into()],
        disk: None,
        tpm: None,
        tests: vec![],
    })
}

fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).into()).collect()
}

fn unit(
    name: &str,
    platform: Platform,
    features: &[String],
    linker_script: String,
    output: UnitOutput,
) -> CompilationUnit {
    StageUnit {
        name: name.into(),
        platform,
        features: features.to_vec(),
        // ARMv5TE has no atomic instructions.
        codegen: match platform {
            Platform::Armv5te => &["--cfg=portable_atomic_unsafe_assume_single_core"],
            _ => &[],
        },
        linker_script,
        output,
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fstart_image_build::build_plan::ImageOperation;

    const MJ11: BoardFacts = BoardFacts {
        soc: AspeedSoc::Ast2500,
        flash_size: 64 * 1024 * 1024,
        emulator: Some(AspeedEmulator::Ast2500Evb),
    };

    #[test]
    fn ast2500_bootblock_executes_in_place_and_loads_main_into_dram() {
        let plan = resolve(MJ11, BuildSelection::default()).unwrap();
        let [bootblock, main] = &plan.units[..] else {
            panic!("bootblock and main")
        };
        assert_eq!(bootblock.target, "armv5te-none-eabi");
        let script = bootblock.linker_script.as_deref().unwrap();
        assert!(script.contains("KEEP(*(.head.aspeed))"));
        assert!(script.contains("ROM (rx) : ORIGIN = 0x0, LENGTH = 0x1000000"));
        assert!(script.contains("RAM (rw) : ORIGIN = 0x1e720000"));
        assert_eq!(main.features, ["bundle-ast2500"]);
        let UnitOutput::Executable {
            load_address,
            flat_capacity,
            ..
        } = main.output
        else {
            panic!("main is an executable")
        };
        let soc = crate::layout::AST2500;
        assert_eq!(
            (load_address, flat_capacity),
            (soc.main_stage_base, soc.main_stage_size)
        );
        assert!(
            soc.handoff_addr + fstart_core::handoff::HANDOFF_MAX_SIZE as u64 <= soc.main_stage_base
        );
    }

    #[test]
    fn elf_payloads_come_from_the_kernel_input() {
        let selection = BuildSelection {
            payload: Some("elf".into()),
            ..BuildSelection::default()
        };
        let plan = resolve(MJ11, selection).unwrap();
        assert_eq!(plan.units[1].features, ["bundle-ast2500", "payload-elf"]);
        assert_eq!(plan.inputs[0].name, "kernel");
        let linux = BuildSelection {
            payload: Some("linux".into()),
            ..BuildSelection::default()
        };
        assert!(resolve(MJ11, linux).is_err());
    }

    #[test]
    fn the_ast2600_runs_armv7_stages_from_its_own_sram() {
        let facts = BoardFacts {
            soc: AspeedSoc::Ast2600,
            emulator: Some(AspeedEmulator::Ast2600Evb),
            ..MJ11
        };
        let plan = resolve(facts, BuildSelection::default()).unwrap();
        let [bootblock, main] = &plan.units[..] else {
            panic!("bootblock and main")
        };
        for unit in [bootblock, main] {
            assert_eq!(unit.target, "armv7a-none-eabi");
            assert_eq!(unit.features, ["bundle-ast2600"]);
        }
        let script = bootblock.linker_script.as_deref().unwrap();
        assert!(script.contains("RAM (rw) : ORIGIN = 0x10000000"));
        assert!(plan.run.unwrap().machine.starts_with("ast2600-evb,"));
    }

    #[test]
    fn the_flash_console_reserves_the_end_of_the_firmware_window() {
        let selection = BuildSelection {
            debug: vec!["flash-console".into()],
            ..BuildSelection::default()
        };
        let plan = resolve(MJ11, selection).unwrap();
        for unit in &plan.units {
            assert!(unit.features.iter().any(|f| f == "flash-console"));
        }
        let [image, flash] = &plan.images[..] else {
            panic!("ffs and flash steps")
        };
        let ImageOperation::Ffs(assembly) = &image.operation else {
            panic!("an FFS image")
        };
        assert!(matches!(flash.operation, ImageOperation::XipFlash(_)));
        let reserved = &assembly.build.reserved_regions;
        assert_eq!(reserved.len(), 1);
        assert_eq!(
            (reserved[0].offset, reserved[0].size),
            (0xfc_0000, 0x4_0000)
        );

        let selection = BuildSelection {
            debug: vec!["ehci".into()],
            ..BuildSelection::default()
        };
        assert!(resolve(MJ11, selection).is_err());
    }

    #[test]
    fn ast2400_generation_stages_use_its_dram_and_sram() {
        for soc in [AspeedSoc::Ast2400, AspeedSoc::Ast1250] {
            let facts = BoardFacts {
                soc,
                flash_size: 32 * 1024 * 1024,
                emulator: Some(AspeedEmulator::PalmettoBmc),
            };
            let plan = resolve(facts, BuildSelection::default()).unwrap();
            let [bootblock, main] = &plan.units[..] else {
                panic!("bootblock and main")
            };
            assert_eq!(bootblock.features, ["bundle-ast2400"]);
            assert_eq!(main.features, ["bundle-ast2400"]);
            let script = bootblock.linker_script.as_deref().unwrap();
            assert!(script.contains("RAM (rw) : ORIGIN = 0x1e720000"));
            let UnitOutput::Executable { load_address, .. } = main.output else {
                panic!("main is an executable")
            };
            assert_eq!(load_address, 0x4400_0000);
            let run = plan.run.unwrap();
            assert_eq!(
                run.machine,
                "palmetto-bmc,execute-in-place=on,fmc-model=n25q256a"
            );
        }
    }

    #[test]
    fn only_the_ast2500_has_an_image_of_more_than_16_mib() {
        for (soc, flash_size, mib) in [
            (AspeedSoc::Ast2500, 64 << 20, 64),
            (AspeedSoc::Ast2500, 32 << 20, 32),
            (AspeedSoc::Ast2400, 32 << 20, 16),
            (AspeedSoc::Ast2600, 64 << 20, 16),
        ] {
            let facts = BoardFacts {
                soc,
                flash_size,
                emulator: None,
            };
            let plan = resolve(facts, BuildSelection::default()).unwrap();
            let Some(ImageOperation::XipFlash(flash)) = plan.images.last().map(|i| &i.operation)
            else {
                panic!("a flash step")
            };
            assert_eq!(flash.firmware.size, mib << 20);
        }
    }

    #[test]
    fn rejects_flash_smaller_than_the_firmware_window() {
        let small = BoardFacts {
            flash_size: 8 * 1024 * 1024,
            ..MJ11
        };
        assert!(resolve(small, BuildSelection::default()).is_err());
    }
}
