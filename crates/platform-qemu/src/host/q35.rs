//! q35: x86 stages started from the reset vector of a top-mapped flash.

use super::{QemuOptions, boot_tests, region, span, stack_heap, strings};
use crate::facts::VirtMachine;
use fstart_core::layout::RegionKind as Kind;
use fstart_core::*;
use fstart_image_build::{
    build_plan::{
        BootImageFormat, BootstrapRole, BuildPlan, FfsAssembly as Assembly, FileAlignment,
        ImageOperation, ImageStep, InputFile, SmmFfsImage, SmmRelocation, SmmUnit, StageUnit,
        UnitOutput,
    },
    elf::{Architecture, Descriptor, Expectations},
    layout::EncodedLayout,
    linker::{X86BodyShape, X86PrologBody},
    plan::{BuildSelection, PlanError, Span},
    run::{RunArtifact, RunDisk, RunMedia, RunRecipe},
    smm_image::ImageOptions,
    x86_flash::{SlotLayoutKind, X86FlashAssembly, compute_slot_layout},
};
extern crate std;
use std::{
    boxed::Box,
    collections::BTreeMap,
    format,
    string::{String, ToString},
    vec,
    vec::Vec,
};

/// The name of the x86 flash image step.
const FLASH_STEP: &str = "flash";
/// The top-mapped flash.
const FLASH: Span = span(0xff00_0000, 0x0100_0000);
/// Where the FFS of an image without slots starts.
const FFS_BASE: u64 = 0xff10_0000;
/// The stage's statics, stack and heap.
///
/// Top 16 MiB of low RAM is reserved for TSEG: Q35 TSEG always sits at the
/// top of installed RAM and is hidden from non-SMM access once SMM locks it,
/// so firmware statics (stack/heap/BSS, carved top-down) must live below it.
/// 16 MiB covers every ESMRAMC size encoding plus the usual extended-TSEG
/// settings; larger decoded TSEGs are rejected loudly at runtime (see
/// `init_mp_smm`), never silently overlapped.
const RAM: Span = span(0x0100_0000, 0x3e00_0000);
const STACK_SIZE: u64 = 0x0040_0000;
const HEAP_SIZE: u64 = 0x0020_0000;

/// Split prolog+body entry mechanism of the x86_64 stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryMode {
    /// Body linked in DRAM; RO prolog copies it from flash and jumps.
    LoadAndJump,
    /// Body linked at `QEMU_Q35_XIP_ALIAS_VADDR`; RO prolog maps it XIP.
    XipAlias,
}

/// The linked stage and the flash it is composed into.
struct Linked {
    linker_script: String,
    output: UnitOutput,
    /// Load address the FFS records for the stage.
    load_address: u64,
    /// The FFS window in an image without slots.
    firmware: Span,
    flash: X86FlashAssembly,
}

/// The x86_64 stage: a RO prolog at the reset vector starts a body stored in
/// the FFS.
pub(super) fn long_mode(
    selection: BuildSelection,
    options: QemuOptions,
) -> Result<BuildPlan, PlanError> {
    let entry_mode = match options.entry_mode.as_deref() {
        None | Some("load-and-jump") => EntryMode::LoadAndJump,
        Some("xip-alias") => EntryMode::XipAlias,
        Some(other) => {
            return Err(format!(
                "unknown entry-mode '{other}'; expected load-and-jump or xip-alias"
            )
            .into());
        }
    };
    let slots = SlotLayoutKind::from_option(options.layout.as_deref())?;
    let payload = selection.payload.unwrap_or_else(|| "halt".into());
    if payload == "crabios" && matches!(entry_mode, EntryMode::XipAlias) {
        // Its stage runs at a virtual alias, not at the address crabios
        // would have to reserve.
        return Err(PlanError::unsupported_payload(
            "crabios needs the load-and-jump entry mode",
        ));
    }
    let payload_config = match payload.as_str() {
        // crabios is part of the stage: no payload file.
        "halt" | "crabios" => None,
        "uefi" => Some(PayloadConfig {
            kind: PayloadKind::UefiPayload,
            fdt: FdtSource::Platform,
            dtb_addr: None,
            compression: crate::compression::PAYLOAD,
            firmware: None,
        }),
        "coreboot" => Some(x86_coreboot_payload(crate::compression::PAYLOAD)),
        _ => {
            return Err(PlanError::unsupported_payload(
                "q35 supports halt, UEFI, crabios and coreboot payloads",
            ));
        }
    };
    let linked = link_prolog_body(entry_mode, slots)?;
    let run = recipe(VirtMachine::Q35, slots);
    build_plan(Platform::X86_64, payload, payload_config, linked, run)
}

/// The 32-bit stage: linked below the reset vector, in place in flash.
pub(super) fn protected_mode(selection: BuildSelection) -> Result<BuildPlan, PlanError> {
    let payload = selection.payload.unwrap_or_else(|| "halt".into());
    if payload != "halt" {
        // CrabEFI and the coreboot payload launcher are x86_64-only.
        return Err(PlanError::unsupported_payload(
            "32-bit q35 supports only the halt payload",
        ));
    }
    let run = RunRecipe {
        cpu: Some("coreduo".into()),
        ..recipe(VirtMachine::Q35ProtectedMode, SlotLayoutKind::Plain)
    };
    build_plan(Platform::X86, payload, None, link_top_aligned()?, run)
}

/// Plain images boot from `-bios`; slot layouts (`ro-a`, `ro-a-b`) boot from
/// writable `-drive if=pflash` so the `SLOT_STATE` journal can be programmed
/// and erased.
fn recipe(machine: VirtMachine, slots: SlotLayoutKind) -> RunRecipe {
    let artifact = RunArtifact::Step(FLASH_STEP.into());
    let media = match slots {
        SlotLayoutKind::Plain => RunMedia::Bios { artifact },
        SlotLayoutKind::RoA | SlotLayoutKind::RoAB => RunMedia::Pflash {
            artifact,
            unit: 0,
            size: crate::QEMU_Q35_PFLASH_SIZE,
            readonly: false,
        },
    };
    RunRecipe {
        qemu: "qemu-system-x86_64".into(),
        machine: "q35".into(),
        cpu: None,
        accel_kvm: true,
        memory: Some("1G".into()),
        smp: Some("1".into()),
        nographic: false,
        media: vec![media],
        devices: strings(&["bochs-display"]),
        args: strings(&[
            "-no-reboot",
            "-display",
            "none",
            "-chardev",
            "stdio,id=char0,mux=on,signal=off",
            "-serial",
            "chardev:char0",
            "-mon",
            "chardev=char0,mode=readline",
            "-vga",
            "none",
        ]),
        disk: Some(RunDisk::Ide),
        tpm: Some("tpm-tis".into()),
        tests: boot_tests::boot_tests(machine),
    }
}

fn link_prolog_body(entry_mode: EntryMode, slots: SlotLayoutKind) -> Result<Linked, PlanError> {
    let (stack, heap) = stack_heap(RAM, STACK_SIZE, HEAP_SIZE)?;
    let prolog = span(crate::QEMU_Q35_PROLOG_BASE, crate::QEMU_Q35_PROLOG_SIZE);
    let prolog_ram = span(
        crate::QEMU_Q35_PROLOG_RAM_BASE,
        crate::QEMU_Q35_PROLOG_RAM_SIZE,
    );
    let (shape, image) = match entry_mode {
        EntryMode::LoadAndJump => (X86BodyShape::LoadAndJump { execution: RAM }, RAM),
        EntryMode::XipAlias => {
            let alias = span(
                crate::QEMU_Q35_XIP_ALIAS_VADDR,
                crate::QEMU_Q35_XIP_ALIAS_SIZE,
            );
            (X86BodyShape::XipAlias { alias }, alias)
        }
    };
    let regions = [
        RAM.region(Kind::Writable),
        stack.region(Kind::Stack),
        heap.region(Kind::Heap),
        image.region(Kind::Image),
        FLASH.region(Kind::Flash),
        prolog_ram.region(Kind::Reserved),
    ];
    let layout = X86PrologBody {
        prolog,
        prolog_ram,
        shape,
        writable: RAM,
        heap,
        stack,
        boot_hart_id: 0,
        descriptor: EncodedLayout::encode(0, &regions).map_err(|e| e.to_string())?,
    };
    let firmware = span(FFS_BASE, crate::QEMU_Q35_PROLOG_BASE - FFS_BASE);
    let (size, ffs_offset, region_size, slot_layout) = match slots {
        SlotLayoutKind::Plain => (FLASH.size, FFS_BASE - FLASH.base, firmware.size, None),
        SlotLayoutKind::RoA | SlotLayoutKind::RoAB => {
            let size = crate::QEMU_Q35_PFLASH_SIZE;
            let layout = compute_slot_layout(
                size,
                crate::QEMU_Q35_PROLOG_SIZE,
                crate::QEMU_Q35_VARSTORE_SIZE,
                slots,
            )?;
            (
                size,
                layout.ro_offset,
                layout.region_size,
                layout.slot_layout,
            )
        }
    };
    Ok(Linked {
        linker_script: layout.linker_script()?,
        output: UnitOutput::Executable {
            expectations: layout.elf_expectations()?,
            load_address: layout.body_entry(),
            flat_capacity: layout.body_storage().size,
        },
        load_address: layout.body_entry(),
        firmware,
        flash: X86FlashAssembly {
            ffs: ImageStep::FFS.into(),
            stage_unit: "stage".into(),
            size,
            ffs_offset,
            prolog_body: Some(layout.flash_config(region_size, slot_layout)?),
        },
    })
}

fn link_top_aligned() -> Result<Linked, PlanError> {
    let (stack, heap) = stack_heap(RAM, STACK_SIZE, HEAP_SIZE)?;
    let firmware = span(FFS_BASE, 0x00ef_f000);
    let regions = [
        RAM.region(Kind::Writable),
        stack.region(Kind::Stack),
        heap.region(Kind::Heap),
        FLASH.region(Kind::Image),
        FLASH.region(Kind::Flash),
        firmware.region(Kind::Firmware),
    ];
    let descriptor = EncodedLayout::encode(0, &regions).map_err(|e| e.to_string())?;
    let expectations = Expectations {
        architecture: Architecture::X86,
        elf64: false,
        little_endian: true,
        stored: vec![FLASH],
        runtime: vec![FLASH, RAM],
        identity_mapping: false,
        entry: Some(0xffff_fff0),
        copy: None,
        descriptor: Some(Descriptor {
            section: ".fstart.layout".into(),
            start_symbol: "_fstart_layout_start".into(),
            end_symbol: "_fstart_layout_end".into(),
            bytes: descriptor.as_bytes().to_vec(),
            reservation: FLASH,
        }),
        stored_flags: None,
        symbols: BTreeMap::from([
            ("_stack_bottom".into(), stack.base),
            ("_stack_top".into(), stack.end()?),
            ("_FSTART_HEAP".into(), heap.base),
        ]),
        stack_audit: None,
    };
    expectations.validate()?;
    Ok(Linked {
        linker_script: top_aligned_script(heap, stack, &descriptor)?,
        output: UnitOutput::Executable {
            expectations,
            load_address: FLASH.base,
            flat_capacity: FLASH.size,
        },
        load_address: FLASH.base,
        firmware,
        flash: X86FlashAssembly {
            ffs: ImageStep::FFS.into(),
            stage_unit: "stage".into(),
            size: FLASH.size,
            ffs_offset: FFS_BASE - FLASH.base,
            prolog_body: None,
        },
    })
}

/// Top-aligned XIP stage with the reset vector, plus the linked descriptor the
/// common ELF validation requires.
fn top_aligned_script(
    heap: Span,
    stack: Span,
    descriptor: &EncodedLayout,
) -> Result<String, String> {
    use std::fmt::Write as _;
    let data_len = heap.base - RAM.base;
    let mut out = String::new();
    writeln!(
        out,
        "OUTPUT_ARCH({})\nENTRY(_start)\n_boot_hart_id = 0;\nMEMORY {{\n \
         ROM (rx) : ORIGIN = {:#x}, LENGTH = {:#x}\n \
         RAM (rwx) : ORIGIN = {:#x}, LENGTH = {:#x}\n \
         HEAP (rw) : ORIGIN = {:#x}, LENGTH = {:#x}\n \
         STACK (rw) : ORIGIN = {:#x}, LENGTH = {:#x}\n}}",
        Platform::X86.linker_arch(),
        FLASH.base,
        FLASH.size,
        RAM.base,
        data_len,
        heap.base,
        heap.size,
        stack.base,
        stack.size
    )
    .map_err(|e| e.to_string())?;
    let bootblock_top = FLASH.end()? - 0x1000;
    writeln!(out, "SECTIONS\n{{\n    /* x86 bootblock: place the C environment at the top of ROM. */\n    _bootblock_top = {bootblock_top:#x};")
        .map_err(|e| e.to_string())?;
    out.push_str("    _bootblock_program_size = SIZEOF(.text) + SIZEOF(.fstart.layout) + SIZEOF(.fstart.anchor) + SIZEOF(.rodata) + SIZEOF(.data);\n");
    out.push_str(
        "    _bootblock_base = ((_bootblock_top - _bootblock_program_size) & ~0xfff) - 0x1000;\n",
    );
    out.push_str("    .text _bootblock_base : {\n        _bootblock = .;\n        _text_start = .;\n        KEEP(*(.text.entry))\n        *(.text .text.* .ltext .ltext.*)\n        _text_end = .;\n    } > ROM\n");
    out.push_str(&fstart_image_build::linker::layout_section(
        descriptor, "ROM",
    ));
    writeln!(
        out,
        "    .fstart.anchor : ALIGN(16) {{\n        _fstart_anchor_early = .;\n        *(.fstart.anchor)\n        _fstart_early_microcode_enabled = .;\n        LONG(0)\n        . = ALIGN(8);\n        _FSTART_HEAP_SIZE = .;\n        LONG({:#x})\n    }} > ROM\n",
        heap.size
    )
    .map_err(|e| e.to_string())?;
    out.push_str("    .rodata : ALIGN(16) {\n        _rodata_start = .;\n        *(.rodata .rodata.* .lrodata .lrodata.*)\n        _rodata_end = .;\n    } > ROM\n");
    // Statically resolved GOT; i386 links always reserve a `.got.plt` header.
    out.push_str("    .got : ALIGN(8) { *(.got) *(.got.plt) } > ROM\n");
    out.push_str("    .data : ALIGN(16) {\n        _data_start = .;\n        *(.data .data.* .ldata .ldata.*)\n        _data_end = .;\n    } > RAM AT > ROM\n    _data_load = LOADADDR(.data);\n");
    out.push_str("    .bss (NOLOAD) : ALIGN(16) {\n        _bss_start = .;\n        *(.bss .bss.* .lbss .lbss.*)\n        *(COMMON)\n        _bss_end = .;\n    } > RAM\n");
    writeln!(
        out,
        "    .fstart.heap (NOLOAD) : ALIGN(16) {{\n        _FSTART_HEAP = .;\n        . = . + {:#x};\n    }} > HEAP\n",
        heap.size
    )
    .map_err(|e| e.to_string())?;
    writeln!(
        out,
        "    .stack (NOLOAD) : ALIGN(16) {{\n        _stack_bottom = .;\n        . = . + {:#x};\n        . = ALIGN(16);\n        _stack_top = .;\n        _writable_end = .;\n    }} > STACK\n",
        stack.size
    )
    .map_err(|e| e.to_string())?;
    out.push_str("\n    /* x86 CAR/postcar symbols (CAR disabled) */\n    _has_car = 0;\n    _car_base = 0;\n    _car_size = 0;\n    _ecar_stack = _stack_top;\n    _rom_mtrr_base = 0;\n    _rom_mtrr_mask = 0;\n");
    let boot_block_addr = FLASH.base + FLASH.size - 0x1000;
    let reset_addr = FLASH.base + FLASH.size - 16;
    writeln!(
        out,
        "\n    /* x86: 16-bit/32-bit/64-bit entry code + reset vector */\n    .x86boot {boot_block_addr:#x} : AT({boot_block_addr:#x}) {{\n        KEEP(*(.x86boot))\n    }} > ROM\n\n    .reset {reset_addr:#x} : AT({reset_addr:#x}) {{\n        KEEP(*(.reset))\n    }} > ROM\n"
    )
    .map_err(|e| e.to_string())?;
    writeln!(out, "    _binary_end = .;").map_err(|e| e.to_string())?;
    out.push_str("    ASSERT(_bootblock >= ORIGIN(ROM), \"x86 bootblock does not fit in ROM\")\n");
    out.push_str("    ASSERT(_data_load + SIZEOF(.data) <= _bootblock_top, \"x86 bootblock overlaps reset entry area\")\n");
    out.push_str(
        "    ASSERT(_bss_end <= ORIGIN(HEAP), \"stage data/BSS exceed resolved capacity\")\n}\n",
    );
    Ok(out)
}

fn build_plan(
    platform: Platform,
    payload: String,
    payload_config: Option<PayloadConfig>,
    linked: Linked,
    run: RunRecipe,
) -> Result<BuildPlan, PlanError> {
    // The prolog finds the body through the FFS and reads it from flash.
    let (bootstrap, file_alignments) = if linked.flash.prolog_body.is_some() {
        let body = FileAlignment {
            file: "stage".into(),
            alignment: 4096,
        };
        (vec![("stage".into(), BootstrapRole::Mainstage)], vec![body])
    } else {
        (vec![], vec![])
    };
    let assembly = Assembly {
        platform,
        memory: vec![
            region("flash", FLASH, RegionKind::Rom),
            region("workram", span(0x0010_0000, 0x3ff0_0000), RegionKind::Ram),
        ],
        flash: None,
        bootstrap,
        stages: StageLayout::Monolithic(MonolithicConfig {
            external: false,
            build: StageBuildConfig {
                firmware_image: Some(FirmwareImageConfig {
                    temp_ram_buffer: None,
                }),
                verify_firmware: true,
                payload: true,
                pci: true,
                ..Default::default()
            },
            load_addr: linked.load_address,
            data_addr: Some(RAM.base),
            stack_size: STACK_SIZE as u32,
            heap_size: Some(HEAP_SIZE as u32),
        }),
        security: default_security_config(),
        payload: payload_config,
        microcode: None,
        data_assets: vec![],
        file_assets: vec![],
        stage_compression: None,
        file_alignments,
        smm: Some(SmmFfsImage {
            unit: "smm".into(),
            amd_tseg_check: None,
        }),
        full_flash_image: false,
        boot_image_format: BootImageFormat::None,
        boot_hart_id: 0,
        build: BoardBuildPolicy {
            firmware_image: FirmwareImagePolicy::memory_mapped(
                linked.firmware.base,
                linked.firmware.size,
            ),
            flash_image: None,
            ..Default::default()
        },
    };
    let mut features: Vec<String> = vec!["bundle-q35".into()];
    let mut inputs = vec![];
    match payload.as_str() {
        "uefi" => features.push("payload-uefi".into()),
        "crabios" => features.push("payload-crabios".into()),
        "coreboot" => {
            features.push("payload-coreboot".into());
            // The payload ELF; the assembler enforces what actually fits.
            inputs.push(InputFile {
                name: "kernel".into(),
                default: None,
                capacity: linked.firmware.size,
            });
        }
        _ => {}
    }
    // The monolithic stage embeds the board's SMM handler image.
    let smm = SmmUnit {
        name: "smm".into(),
        platform,
        features: strings(&["smm", "bundle-smm"]),
        // Direct relative calls; absolute cross-section references are
        // audited.
        relocation: SmmRelocation::Static,
        environment_values: BTreeMap::new(),
        image: ImageOptions {
            entry_count: 8,
            stack_size: 0x400,
            coreboot_module_args: false,
            coreboot_header: false,
        },
    };
    let stage = StageUnit {
        name: "stage".into(),
        platform,
        features,
        // x86_64 links a static non-PIE image with a large code model.
        codegen: if platform == Platform::X86_64 {
            &[
                "-Crelocation-model=static",
                "-Ccode-model=large",
                "-Zplt=yes",
            ]
        } else {
            &[]
        },
        linker_script: linked.linker_script,
        output: linked.output,
    };
    let plan = BuildPlan {
        options: Default::default(),
        payload,
        units: vec![smm.into(), stage.into()],
        stages: vec!["stage".into()],
        platform,
        images: vec![
            assembly.into(),
            ImageStep::new(FLASH_STEP, ImageOperation::X86Flash(Box::new(linked.flash))),
        ],
        inputs,
        run: Some(run),
    };
    plan.order()?;
    Ok(plan)
}
