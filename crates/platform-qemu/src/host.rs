//! Concrete QEMU virt plans. Machine policy composes one shared image projection.
//! Hardware flows and the AArch64 reset copier are unchanged.
extern crate std;
use crate::facts::{VirtBoardFacts, VirtMachine};
use fstart_core::*;
use fstart_image_build::{
    build_plan::{
        BootImageFormat, BootstrapRole, BuildPlan, CargoTarget, CompilationUnit,
        FfsAssembly as Assembly, FileAlignment, ImageOperation, ImageStep, InputFile,
        SmmRelocation, SmmUnit, UnitOutput,
    },
    layout::EncodedLayout,
    linker::{X86BodyShape, X86PrologBody, Xip},
    plan::{BuildSelection, HostPlan, PlanError, ResolvedPlan, Span},
    run::{RunArtifact, RunDisk, RunMedia, RunRecipe},
    x86_flash::{SlotLayoutKind, X86FlashAssembly, X86PrologBodyFlash, compute_slot_layout},
};
use std::{
    boxed::Box,
    collections::BTreeMap,
    string::{String, ToString},
    vec,
    vec::Vec,
};

mod boot_tests;

/// Platform-owned `--option`s for QEMU plans.
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct QemuOptions {
    /// Entry mechanism for x86_64 `qemu-q35`: `load-and-jump` (default) or `xip-alias`.
    pub entry_mode: Option<String>,
    /// Flash slot layout for x86_64 `qemu-q35`: `plain` (default), `ro-a`, or `ro-a-b`.
    pub layout: Option<String>,
}

/// Split prolog+body entry mechanism selected for x86_64 `qemu-q35`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Q35EntryMode {
    /// Body linked in DRAM; RO prolog copies it from flash and jumps.
    LoadAndJump,
    /// Body linked at `QEMU_Q35_XIP_ALIAS_VADDR`; RO prolog maps it XIP.
    XipAlias,
}

pub struct Plan<B>(core::marker::PhantomData<B>);
impl<B: VirtBoardFacts> HostPlan<B> for Plan<B> {
    type Options = QemuOptions;

    fn resolve(selection: BuildSelection, options: QemuOptions) -> Result<ResolvedPlan, PlanError> {
        resolve_with_options(B::MACHINE, selection, options)
    }
}

impl<B: VirtBoardFacts> fstart_image_build::acpi::HostAcpi<B> for Plan<B> {
    fn acpi_baselines(_base: u64) -> Result<fstart_image_build::acpi::AcpiOutcome, String> {
        Ok(fstart_image_build::acpi::AcpiOutcome::NotApplicable {
            reason: "QEMU supplies ACPI via fw_cfg or boots with device tree".into(),
        })
    }
}

/// Platform-owned presets, not a board-authored lifecycle or geometry schema.
/// ARM retains two physical 64-MiB banks. RISC-V has one physical 32-MiB
/// bank: the initial stage and subsequent files are packed together at actual
/// size, not separated by an artificial half-bank reservation.
struct MachinePolicy {
    platform: Platform,
    target: &'static str,
    bundle: &'static str,
    flash: Span,
    execution: Option<Span>,
    writable: Span,
    stack_size: u64,
    heap_size: u64,
    kernel: Span,
    kernel_file: &'static str,
    runtime: Option<(Span, FirmwareKind, &'static str)>,
    dtb: Span,
}

const fn span(base: u64, size: u64) -> Span {
    Span { base, size }
}

impl VirtMachine {
    fn policy(self, payload: &str) -> Result<MachinePolicy, PlanError> {
        if !matches!(payload, "halt" | "linux" | "uefi") {
            return Err(PlanError::unsupported_payload(
                "QEMU virt supports halt, Linux and (where available) UEFI",
            ));
        }
        Ok(match self {
            Self::Q35 | Self::Q35ProtectedMode | Self::Sbsa | Self::SifiveU => {
                return Err("QEMU machine is not a virt preset".into());
            }
            Self::Riscv64 => MachinePolicy {
                platform: Platform::Riscv64,
                target: "riscv64gc-unknown-none-elf",
                bundle: "bundle-riscv64",
                flash: span(0x2000_0000, 0x0200_0000),
                execution: None,
                writable: span(0x8100_0000, 0x0040_0000),
                stack_size: 0x0010_0000,
                heap_size: 0x0004_0000,
                kernel: span(0x8200_0000, 0x0400_0000),
                kernel_file: "Image",
                runtime: Some((
                    span(0x8010_0000, 0x0020_0000),
                    FirmwareKind::RiscvDynamicFirmware,
                    "fw_dynamic.bin",
                )),
                dtb: span(
                    if payload == "uefi" {
                        0x80f0_0000
                    } else {
                        0x87f0_0000
                    },
                    0x0001_0000,
                ),
            },
            Self::Armv7 => {
                if payload == "uefi" {
                    return Err(PlanError::unsupported_payload(
                        "ARMv7 virt does not support UEFI",
                    ));
                }
                MachinePolicy {
                    platform: Platform::Armv7,
                    target: "armv7a-none-eabi",
                    bundle: "bundle-armv7",
                    flash: span(0, 0x0800_0000),
                    execution: None,
                    writable: span(0x4020_0000, 0x0010_0000),
                    stack_size: 0x0004_0000,
                    heap_size: 0x0004_0000,
                    kernel: span(0x4100_0000, 0x0400_0000),
                    kernel_file: "zImage",
                    runtime: None,
                    dtb: span(0x40f0_0000, 0x0001_0000),
                }
            }
            Self::Aarch64 => MachinePolicy {
                platform: Platform::Aarch64,
                target: "aarch64-unknown-none",
                bundle: "bundle-aarch64",
                flash: span(0, 0x0800_0000),
                execution: Some(span(0x4040_0000, 0x0040_0000)),
                writable: span(0x4080_0000, 0x0080_0000),
                stack_size: 0x0030_0000,
                heap_size: 0x0010_0000,
                kernel: span(0x4100_0000, 0x0400_0000),
                kernel_file: "Image",
                runtime: Some((
                    span(0x0e09_0000, 0x0020_0000),
                    FirmwareKind::ArmTrustedFirmware,
                    "bl31.bin",
                )),
                dtb: span(0x4010_0000, 0x0001_0000),
            },
        })
    }
}

/// One backend-free PCI function on the virt-class machines, so every
/// normal boot exercises ECAM enumeration and BAR assignment.
const PCI_TEST_DEVICE: &str = "virtio-scsi-pci,id=fstart-pci-test";

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(ToString::to_string).collect()
}

/// The launch recipe of a virt preset.
fn virt_recipe(machine: VirtMachine) -> RunRecipe {
    let base = RunRecipe {
        qemu: String::new(),
        machine: String::new(),
        cpu: None,
        accel_kvm: false,
        memory: None,
        smp: None,
        nographic: true,
        media: vec![],
        devices: strings(&[PCI_TEST_DEVICE]),
        args: strings(&["-no-reboot"]),
        disk: Some(RunDisk::Nvme),
        tpm: None,
        tests: boot_tests::boot_tests(machine),
    };
    match machine {
        VirtMachine::Riscv64 => RunRecipe {
            qemu: "qemu-system-riscv64".into(),
            machine: "virt".into(),
            media: vec![RunMedia::Pflash {
                artifact: RunArtifact::Step(ImageStep::FFS.into()),
                unit: 0,
                size: 32 * 1024 * 1024,
                readonly: false,
            }],
            args: strings(&["-bios", "none", "-no-reboot"]),
            ..base
        },
        VirtMachine::Aarch64 => RunRecipe {
            qemu: "qemu-system-aarch64".into(),
            machine: "virt,secure=on,virtualization=on,gic-version=3".into(),
            cpu: Some("cortex-a72".into()),
            media: vec![RunMedia::SplitPflash {
                artifact: RunArtifact::Step(ImageStep::FFS.into()),
                bank_size: 64 * 1024 * 1024,
            }],
            ..base
        },
        VirtMachine::Armv7 => RunRecipe {
            qemu: "qemu-system-arm".into(),
            machine: "virt,highmem-ecam=off".into(),
            cpu: Some("cortex-a15".into()),
            media: vec![RunMedia::SplitPflash {
                artifact: RunArtifact::Step(ImageStep::FFS.into()),
                bank_size: 64 * 1024 * 1024,
            }],
            ..base
        },
        _ => unreachable!("not a virt preset"),
    }
}

/// The name of q35's x86 flash image step.
const X86_FLASH: &str = "flash";

/// The image steps of a machine model after its FFS: q35 boots the
/// top-mapped x86 flash composed from the FFS and the linked stage.
fn flash_steps(
    machine: VirtMachine,
    policy: &QemuPolicy,
    flash_size: u64,
    ffs_offset: u64,
    prolog_body: Option<X86PrologBodyFlash>,
) -> Vec<ImageStep> {
    match (machine.is_q35(), &policy.link) {
        (true, QemuLink::X86 { .. }) => vec![ImageStep::new(
            X86_FLASH,
            ImageOperation::X86Flash(Box::new(X86FlashAssembly {
                ffs: ImageStep::FFS.into(),
                stage_unit: "stage".into(),
                size: flash_size,
                ffs_offset,
                prolog_body,
            })),
        )],
        _ => vec![],
    }
}

/// q35 booting the top-mapped x86 flash image step. Plain images boot from
/// `-bios`; slot layouts (`ro-a`, `ro-a-b`) boot from writable `-drive if=pflash`
/// so the `SLOT_STATE` journal can be programmed and erased. A protected-mode
/// build runs on a CPU without long mode, like the Core Duo it exists for.
fn q35_recipe(machine: VirtMachine, layout: SlotLayoutKind) -> RunRecipe {
    let protected_mode = matches!(machine, VirtMachine::Q35ProtectedMode);
    let media = match layout {
        SlotLayoutKind::Plain => vec![RunMedia::Bios {
            artifact: RunArtifact::Step(X86_FLASH.into()),
        }],
        SlotLayoutKind::RoA | SlotLayoutKind::RoAB => vec![RunMedia::Pflash {
            artifact: RunArtifact::Step(X86_FLASH.into()),
            unit: 0,
            size: crate::QEMU_Q35_PFLASH_SIZE,
            readonly: false,
        }],
    };
    RunRecipe {
        qemu: "qemu-system-x86_64".into(),
        machine: "q35".into(),
        cpu: protected_mode.then(|| "coreduo".into()),
        accel_kvm: true,
        memory: Some("1G".into()),
        smp: Some("1".into()),
        nographic: false,
        media,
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

/// The launch recipe of a non-virt machine model.
fn qemu_recipe(machine: VirtMachine, layout: SlotLayoutKind) -> RunRecipe {
    match machine {
        VirtMachine::Q35 | VirtMachine::Q35ProtectedMode => q35_recipe(machine, layout),
        VirtMachine::Sbsa => RunRecipe {
            qemu: "qemu-system-aarch64".into(),
            machine: "sbsa-ref".into(),
            cpu: Some("max".into()),
            accel_kvm: false,
            memory: None,
            smp: None,
            nographic: true,
            media: vec![
                RunMedia::ExternalPflash {
                    name: boot_tests::SECURE_FIRMWARE.into(),
                    unit: 0,
                    size: 256 * 1024 * 1024,
                },
                RunMedia::Pflash {
                    artifact: RunArtifact::Step(ImageStep::FFS.into()),
                    unit: 1,
                    size: 256 * 1024 * 1024,
                    readonly: false,
                },
            ],
            devices: strings(&[PCI_TEST_DEVICE]),
            args: vec![],
            disk: Some(RunDisk::Nvme),
            tpm: None,
            tests: boot_tests::boot_tests(machine),
        },
        VirtMachine::SifiveU => RunRecipe {
            qemu: "qemu-system-riscv64".into(),
            machine: "sifive_u".into(),
            cpu: None,
            accel_kvm: false,
            memory: Some("1G".into()),
            smp: None,
            nographic: true,
            media: vec![RunMedia::Bios {
                artifact: RunArtifact::Step(ImageStep::FFS.into()),
            }],
            devices: vec![],
            args: vec![],
            disk: Some(RunDisk::Nvme),
            tpm: None,
            tests: boot_tests::boot_tests(machine),
        },
        _ => unreachable!("not a machine-model preset"),
    }
}

pub fn resolve(machine: VirtMachine, selection: BuildSelection) -> Result<BuildPlan, PlanError> {
    let options = selection.options::<QemuOptions>()?;
    resolve_with_options(machine, selection, options)
}

fn resolve_with_options(
    machine: VirtMachine,
    selection: BuildSelection,
    options: QemuOptions,
) -> Result<BuildPlan, PlanError> {
    selection.reject_debug()?;
    match machine {
        VirtMachine::Riscv64 | VirtMachine::Armv7 | VirtMachine::Aarch64 => {
            if options.entry_mode.is_some() {
                return Err(PlanError::unsupported_option(
                    "entry-mode is only supported on qemu-q35",
                ));
            }
            if options.layout.is_some() {
                return Err(PlanError::unsupported_option(
                    "layout is only supported on qemu-q35",
                ));
            }
            resolve_virt(machine, selection)
        }
        VirtMachine::Q35
        | VirtMachine::Q35ProtectedMode
        | VirtMachine::Sbsa
        | VirtMachine::SifiveU => resolve_qemu(machine, selection, options),
    }
}

fn resolve_virt(machine: VirtMachine, selection: BuildSelection) -> Result<BuildPlan, PlanError> {
    use fstart_core::layout::RegionKind as Kind;
    let payload = selection.payload.unwrap_or_else(|| "linux".into());
    let policy = machine.policy(&payload)?;
    let flash = policy.flash;
    let (image, firmware) = if matches!(machine, VirtMachine::Riscv64) {
        (flash, flash)
    } else {
        let image = span(flash.base, flash.size / 2);
        (image, span(image.end()?, flash.size / 2))
    };
    let execution = policy.execution;
    let code = execution.unwrap_or(image);
    let writable = policy.writable;
    let stack = span(
        writable
            .end()?
            .checked_sub(policy.stack_size)
            .ok_or("stack capacity")?,
        policy.stack_size,
    );
    let heap = span(
        stack
            .base
            .checked_sub(policy.heap_size)
            .ok_or("heap capacity")?,
        policy.heap_size,
    );
    let kernel = (payload == "linux").then_some(policy.kernel);
    let runtime = policy.runtime.filter(|_| payload != "halt");
    let dtb = (payload != "halt").then_some(policy.dtb);
    let mut regions = vec![
        image.region(Kind::Image),
        writable.region(Kind::Writable),
        stack.region(Kind::Stack),
        heap.region(Kind::Heap),
        flash.region(Kind::Flash),
        firmware.region(Kind::Firmware),
    ];
    for (kind, range) in [
        (Kind::Execution, execution),
        (Kind::Payload, kernel),
        (Kind::PayloadFirmware, runtime.map(|r| r.0)),
        (Kind::DeviceTree, dtb),
    ] {
        if let Some(range) = range {
            regions.push(range.region(kind));
        }
    }
    let layout = Xip {
        platform: policy.platform,
        boot_image_format: BootImageFormat::None,
        boot_hart_id: 0,
        image,
        execution,
        writable,
        heap,
        stack,
        descriptor: EncodedLayout::encode(0, &regions).map_err(|e| e.to_string())?,
    };
    let mut features = vec![policy.bundle.into()];
    if payload != "halt" {
        features.push(if payload == "linux" {
            "payload-linux".into()
        } else {
            "payload-uefi".into()
        });
    }
    let security = crate::qemu_virt_security_config();
    let assembly = Assembly {
        platform: policy.platform,
        memory: vec![
            MemoryRegion {
                name: hstr("flash"),
                base: flash.base,
                size: flash.size,
                kind: RegionKind::Rom,
            },
            MemoryRegion {
                name: hstr("stage-reservation"),
                base: writable.base,
                size: writable.size,
                kind: RegionKind::Ram,
            },
        ],
        flash: None,
        bootstrap: vec![],
        stages: StageLayout::Monolithic(MonolithicConfig {
            external: false,
            build: StageBuildConfig {
                firmware_image: Some(FirmwareImageConfig {
                    temp_ram_buffer: None,
                }),
                verify_firmware: true,
                payload: true,
                fdt: true,
                pci: true,
                ..Default::default()
            },
            load_addr: code.base,
            data_addr: Some(writable.base),
            stack_size: stack.size as u32,
            heap_size: Some(heap.size as u32),
        }),
        security,
        payload: (payload != "halt").then(|| PayloadConfig {
            kind: if payload == "linux" {
                PayloadKind::LinuxBoot
            } else {
                PayloadKind::UefiPayload
            },
            kernel_file: kernel.map(|_| hstr(policy.kernel_file)),
            kernel_load_addr: kernel.map(|r| r.base),
            x86_zero_page_addr: None,
            fdt: FdtSource::Platform,
            dtb_addr: dtb.map(|r| r.base),
            src_dtb_addr: None,
            bootargs: None,
            print_x86_mtrrs: false,
            compression: crate::compression::PAYLOAD,
            firmware: runtime.map(|(range, kind, file)| FirmwareConfig {
                kind,
                file: hstr(file),
                load_addr: range.base,
            }),
            fit_file: None,
            fit_config: None,
            fit_parse: None,
        }),
        microcode: None,
        data_assets: vec![],
        file_assets: vec![],
        file_alignments: vec![],
        smm: None,
        full_flash_image: true,
        boot_image_format: BootImageFormat::None,
        boot_hart_id: 0,
        build: BoardBuildPolicy {
            firmware_image: FirmwareImagePolicy::memory_mapped(firmware.base, firmware.size),
            flash_image: Some(FirmwareImagePolicy::memory_mapped(flash.base, flash.size)),
            ..Default::default()
        },
    };
    let inputs = [
        ("kernel", policy.kernel_file, kernel),
        (
            "firmware",
            runtime.map_or("", |r| r.2),
            runtime.map(|r| r.0),
        ),
    ]
    .into_iter()
    .filter_map(|(name, file, range)| {
        range.map(|r| InputFile {
            name: name.into(),
            default: Some(file.into()),
            capacity: r.size,
        })
    })
    .collect::<Vec<_>>();
    let plan = BuildPlan {
        options: Default::default(),
        payload: payload.clone(),
        units: vec![CompilationUnit {
            name: "stage".into(),
            cargo_target: CargoTarget::BoardBinary,
            target: policy.target.into(),
            features,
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
            linker_script: Some(fstart_image_build::linker::resolved_xip(&layout)?),
            environment_values: BTreeMap::new(),
            bindings: vec![],
            file_bindings: vec![],
            board_features: vec![],
            output: UnitOutput::Executable {
                expectations: layout.elf_expectations()?,
                load_address: code.base,
                flat_capacity: image.size,
            },
        }],
        stages: vec!["stage".into()],
        platform: assembly.platform,
        images: vec![assembly.into()],
        inputs,
        run: Some(virt_recipe(machine)),
    };
    plan.order()?;
    Ok(plan)
}

/// Link geometry for one non-virt QEMU machine. The sbsa and sifive-u flows
/// reuse the shared XIP/relocation projection; q35 needs x86 reset-vector
/// placement, so it emits focused platform-owned linker text instead of a
/// second lifecycle model.
#[derive(Debug, Clone, Copy)]
enum QemuLink {
    Xip {
        image: Span,
        execution: Option<Span>,
        writable: Span,
    },
    X86 {
        flash: Span,
        ram: Span,
    },
}

/// Payload files for the machines that load a kernel plus OpenSBI firmware.
/// q35 carries no payload files: its UEFI selection mirrors the legacy empty
/// config, and halt selects nothing.
#[derive(Debug, Clone, Copy)]
struct QemuLinuxPayload {
    kernel_file: &'static str,
    kernel_addr: u64,
    kernel_capacity: u64,
    firmware_file: &'static str,
    firmware_addr: u64,
    firmware_capacity: u64,
    dtb_addr: u64,
    dtb_override: Option<&'static str>,
    bootargs: &'static str,
}

/// Platform-owned policy row for one non-virt QEMU machine. Every address,
/// size, compression and payload value is copied verbatim from the retired
/// legacy builders; the linker mechanics follow the shared virt model.
struct QemuPolicy {
    platform: Platform,
    target: &'static str,
    bundle: &'static str,
    boot_hart_id: u32,
    default_payload: &'static str,
    uefi: bool,
    linux: Option<QemuLinuxPayload>,
    link: QemuLink,
    stack_size: u64,
    heap_size: u64,
    memory: Vec<MemoryRegion>,
    firmware_image: Span,
    flash_image: Option<Span>,
    full_flash_image: bool,
    default_security: bool,
    pci: bool,
    fdt: bool,
}

impl VirtMachine {
    fn qemu_policy(self) -> Result<QemuPolicy, String> {
        let linux_payload = |dtb_override| QemuLinuxPayload {
            kernel_file: "Image-riscv64",
            kernel_addr: 0x8400_0000,
            kernel_capacity: 0x0b00_0000,
            firmware_file: "fw_dynamic.bin",
            firmware_addr: 0x8300_0000,
            firmware_capacity: 0x0100_0000,
            dtb_addr: 0x8f00_0000,
            dtb_override,
            bootargs: "console=ttySIF0 earlycon=sbi",
        };
        Ok(match self {
            Self::Q35 | Self::Q35ProtectedMode => QemuPolicy {
                platform: if matches!(self, Self::Q35) {
                    Platform::X86_64
                } else {
                    Platform::X86
                },
                target: if matches!(self, Self::Q35) {
                    "x86_64-unknown-none"
                } else {
                    "i686-unknown-none"
                },
                bundle: "bundle-q35",
                boot_hart_id: 0,
                default_payload: "halt",
                // CrabEFI is x86_64-only.
                uefi: matches!(self, Self::Q35),
                linux: None,
                link: QemuLink::X86 {
                    flash: span(0xff00_0000, 0x0100_0000),
                    // Top 16 MiB of low RAM is reserved for TSEG: Q35 TSEG
                    // always sits at the top of installed RAM and is hidden
                    // from non-SMM access once SMM locks it, so firmware
                    // statics (stack/heap/BSS, carved top-down from `ram`)
                    // must live below it. 16 MiB covers every ESMRAMC size
                    // encoding plus the usual extended-TSEG settings; larger
                    // decoded TSEGs are rejected loudly at runtime (see
                    // `init_mp_smm`), never silently overlapped.
                    ram: span(0x0100_0000, 0x3e00_0000),
                },
                stack_size: 0x0040_0000,
                heap_size: 0x0020_0000,
                memory: vec![
                    MemoryRegion {
                        name: hstr("flash"),
                        base: 0xff00_0000,
                        size: 0x0100_0000,
                        kind: RegionKind::Rom,
                    },
                    MemoryRegion {
                        name: hstr("workram"),
                        base: 0x0010_0000,
                        size: 0x3ff0_0000,
                        kind: RegionKind::Ram,
                    },
                ],
                firmware_image: if matches!(self, Self::Q35) {
                    span(0xff10_0000, crate::QEMU_Q35_PROLOG_BASE - 0xff10_0000)
                } else {
                    span(0xff10_0000, 0x00ef_f000)
                },
                flash_image: None,
                full_flash_image: false,
                default_security: true,
                pci: true,
                fdt: false,
            },
            Self::Sbsa => QemuPolicy {
                platform: Platform::Aarch64,
                target: "aarch64-unknown-none",
                bundle: "bundle-aarch64",
                boot_hart_id: 0,
                default_payload: "halt",
                uefi: false,
                linux: None,
                link: QemuLink::Xip {
                    image: span(0x1000_0000, 0x1000_0000),
                    execution: Some(span(0x100_0010_0000, 0x0040_0000)),
                    writable: span(0x100_0050_0000, 0x0080_0000),
                },
                stack_size: 0x04_0000,
                heap_size: 0x04_0000,
                memory: vec![
                    MemoryRegion {
                        name: hstr("flash"),
                        base: 0x1000_0000,
                        size: 0x1000_0000,
                        kind: RegionKind::Rom,
                    },
                    MemoryRegion {
                        name: hstr("ram"),
                        base: 0x100_0000_0000,
                        size: 0x4000_0000,
                        kind: RegionKind::Ram,
                    },
                ],
                firmware_image: span(0x1010_0000, 0x0ff0_0000),
                flash_image: Some(span(0x1000_0000, 0x1000_0000)),
                full_flash_image: true,
                default_security: false,
                pci: true,
                fdt: false,
            },
            Self::SifiveU => QemuPolicy {
                platform: Platform::Riscv64,
                target: "riscv64gc-unknown-none-elf",
                bundle: "bundle-riscv64",
                boot_hart_id: 1,
                default_payload: "linux",
                uefi: true,
                linux: Some(linux_payload(None)),
                link: QemuLink::Xip {
                    image: span(0x8000_0000, 0x0100_0000),
                    execution: None,
                    // Compact reservation like the RISC-V virt preset: QEMU
                    // places its DTB near the top of RAM, so the linked
                    // running span must not cover the upper DRAM slack.
                    writable: span(0x8100_0000, 0x0040_0000),
                },
                stack_size: 0x04_0000,
                heap_size: 0x04_0000,
                memory: vec![MemoryRegion {
                    name: hstr("dram"),
                    base: 0x8000_0000,
                    size: 0x4000_0000,
                    kind: RegionKind::Ram,
                }],
                firmware_image: span(0x8000_0000, 0x0100_0000),
                flash_image: None,
                full_flash_image: false,
                default_security: false,
                pci: false,
                fdt: true,
            },
            Self::Riscv64 | Self::Armv7 | Self::Aarch64 => {
                return Err("virt machine has no QEMU policy row".into());
            }
        })
    }
}

/// Fixed heap/stack placement at the top of the writable reservation, shared
/// by every non-virt QEMU machine like the existing virt projection.
fn qemu_stack_heap(
    writable: Span,
    stack_size: u64,
    heap_size: u64,
) -> Result<(Span, Span), String> {
    let stack = span(
        writable
            .end()?
            .checked_sub(stack_size)
            .ok_or("stack capacity")?,
        stack_size,
    );
    let heap = span(
        stack.base.checked_sub(heap_size).ok_or("heap capacity")?,
        heap_size,
    );
    if heap.base <= writable.base {
        return Err("heap/stack exceed writable reservation".into());
    }
    Ok((stack, heap))
}

/// x86_64 top-aligned XIP bootblock with reset vector, plus the linked
/// descriptor the common ELF validation requires. Section order and symbols
/// follow the retired BoardConfig x86 layout; only heap/stack placement and
/// the descriptor are shared virt mechanics.
fn qemu_q35_linker_script(
    platform: Platform,
    flash: Span,
    ram: Span,
    heap: Span,
    stack: Span,
    boot_hart_id: u32,
    descriptor: &EncodedLayout,
) -> Result<String, String> {
    use std::fmt::Write as _;
    for range in [flash, ram, heap, stack] {
        range.end()?;
        if range.base % 16 != 0 || range.size % 16 != 0 {
            return Err("unaligned q35 reservation".into());
        }
    }
    if !ram.contains(heap.base, heap.size)
        || !ram.contains(stack.base, stack.size)
        || heap.end()? != stack.base
        || stack.end()? != ram.end()?
    {
        return Err("q35 heap and stack reservations overlap or are inconsistent".into());
    }
    let data_len = heap.base - ram.base;
    let mut out = String::new();
    writeln!(
        out,
        "OUTPUT_ARCH({})\nENTRY(_start)\n_boot_hart_id = {boot_hart_id};\nMEMORY {{\n \
         ROM (rx) : ORIGIN = {:#x}, LENGTH = {:#x}\n \
         RAM (rwx) : ORIGIN = {:#x}, LENGTH = {:#x}\n \
         HEAP (rw) : ORIGIN = {:#x}, LENGTH = {:#x}\n \
         STACK (rw) : ORIGIN = {:#x}, LENGTH = {:#x}\n}}",
        platform.linker_arch(),
        flash.base,
        flash.size,
        ram.base,
        data_len,
        heap.base,
        heap.size,
        stack.base,
        stack.size
    )
    .map_err(|e| e.to_string())?;
    let bootblock_top = flash.end()? - 0x1000;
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
        "    .fstart.anchor : ALIGN(16) {{\n        _fstart_anchor_early = .;\n        *(.fstart.anchor)\n        _fstart_early_microcode_enabled = .;\n        LONG(0)\n        . = ALIGN(8);\n        _FSTART_HEAP_SIZE = .;\n        {}({:#x})\n    }} > ROM\n",
        if platform == Platform::X86 { "LONG" } else { "QUAD" },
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
    if platform == Platform::X86_64 {
        out.push_str(fstart_image_build::linker::x86_entry_page_tables(false));
    }
    let boot_block_addr = flash.base + flash.size - 0x1000;
    let reset_addr = flash.base + flash.size - 16;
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

fn resolve_qemu(
    machine: VirtMachine,
    selection: BuildSelection,
    options: QemuOptions,
) -> Result<BuildPlan, PlanError> {
    use fstart_core::layout::RegionKind as Kind;
    use fstart_image_build::elf::{Architecture, Descriptor, Expectations};
    let policy = machine.qemu_policy()?;
    let entry_mode = match (machine, options.entry_mode.as_deref()) {
        (VirtMachine::Q35, None | Some("load-and-jump")) => Some(Q35EntryMode::LoadAndJump),
        (VirtMachine::Q35, Some("xip-alias")) => Some(Q35EntryMode::XipAlias),
        (VirtMachine::Q35, Some(other)) => {
            return Err(std::format!(
                "unknown entry-mode '{other}'; expected load-and-jump or xip-alias"
            )
            .into());
        }
        (_, Some(_)) => {
            return Err(PlanError::unsupported_option(
                "entry-mode is only supported on qemu-q35",
            ));
        }
        (_, None) => None,
    };
    let slot_layout_kind = match (machine, options.layout.as_deref()) {
        (VirtMachine::Q35, None | Some("plain")) => SlotLayoutKind::Plain,
        (VirtMachine::Q35, Some("ro-a")) => SlotLayoutKind::RoA,
        (VirtMachine::Q35, Some("ro-a-b")) => SlotLayoutKind::RoAB,
        (VirtMachine::Q35, Some(other)) => {
            return Err(
                std::format!("unknown layout '{other}'; expected plain, ro-a or ro-a-b").into(),
            );
        }
        (_, Some(_)) => {
            return Err(PlanError::unsupported_option(
                "layout is only supported on qemu-q35",
            ));
        }
        (_, None) => SlotLayoutKind::Plain,
    };
    let run = qemu_recipe(machine, slot_layout_kind);
    let payload = selection
        .payload
        .unwrap_or_else(|| policy.default_payload.into());
    if !matches!(payload.as_str(), "halt" | "linux" | "uefi" | "coreboot") {
        return Err(PlanError::unsupported_payload(
            "QEMU machine supports halt, Linux, (where available) UEFI and coreboot",
        ));
    }
    let coreboot = payload == "coreboot";
    if coreboot && policy.platform != Platform::X86_64 {
        return Err(PlanError::unsupported_payload(
            "coreboot payloads are x86 only",
        ));
    }
    if payload == "linux" && policy.linux.is_none() {
        return Err(PlanError::unsupported_payload(std::format!(
            "QEMU {} does not support Linux",
            policy.bundle
        )));
    }
    if payload == "uefi" && !policy.uefi {
        return Err(PlanError::unsupported_payload(std::format!(
            "QEMU {} does not support UEFI",
            policy.bundle
        )));
    }
    let linux = (payload == "linux")
        .then_some(policy.linux.as_ref())
        .flatten();
    let keep_firmware = payload != "halt";
    let (writable, stack, heap) = match policy.link {
        QemuLink::Xip { writable, .. } => {
            let (stack, heap) = qemu_stack_heap(writable, policy.stack_size, policy.heap_size)?;
            (writable, stack, heap)
        }
        QemuLink::X86 { ram, .. } => {
            let (stack, heap) = qemu_stack_heap(ram, policy.stack_size, policy.heap_size)?;
            (ram, stack, heap)
        }
    };
    // A DTB reservation exists only for machines with Linux payload files.
    let dtb: Option<Span> = match (keep_firmware, linux) {
        (true, Some(_)) => policy.linux.as_ref().map(|p| span(p.dtb_addr, 0x0001_0000)),
        _ => None,
    };
    let mut regions = vec![
        writable.region(Kind::Writable),
        stack.region(Kind::Stack),
        heap.region(Kind::Heap),
    ];
    // Linker text and ELF expectations per link model.
    let mut prolog_body_flash = None;
    let mut flash_image_size = match policy.link {
        QemuLink::X86 { flash, .. } => flash.size,
        QemuLink::Xip { image, .. } => image.size,
    };
    let mut flash_ffs_offset = match policy.link {
        QemuLink::X86 { flash, .. } => policy.firmware_image.base - flash.base,
        QemuLink::Xip { .. } => 0,
    };
    let (linker_script, expectations, load_address, flat_capacity) = match policy.link {
        QemuLink::Xip {
            image, execution, ..
        } => {
            let code = execution.unwrap_or(image);
            let mut core = vec![
                image.region(Kind::Image),
                image.region(Kind::Flash),
                policy.firmware_image.region(Kind::Firmware),
            ];
            regions.append(&mut core);
            if let Some(exec) = execution {
                regions.push(exec.region(Kind::Execution));
            }
            if let Some(p) = linux {
                regions.push(span(p.kernel_addr, p.kernel_capacity).region(Kind::Payload));
            }
            if keep_firmware && let Some(p) = &policy.linux {
                regions
                    .push(span(p.firmware_addr, p.firmware_capacity).region(Kind::PayloadFirmware));
            }
            if let Some(dtb) = dtb {
                regions.push(dtb.region(Kind::DeviceTree));
            }
            let layout = Xip {
                platform: policy.platform,
                boot_image_format: BootImageFormat::None,
                boot_hart_id: policy.boot_hart_id,
                image,
                execution,
                writable,
                heap,
                stack,
                descriptor: EncodedLayout::encode(0, &regions).map_err(|e| e.to_string())?,
            };
            let script = fstart_image_build::linker::resolved_xip(&layout)?;
            let expected = layout.elf_expectations()?;
            (script, expected, code.base, image.size)
        }
        QemuLink::X86 { flash, .. } if entry_mode.is_some() => {
            let prolog = span(crate::QEMU_Q35_PROLOG_BASE, crate::QEMU_Q35_PROLOG_SIZE);
            let prolog_ram = span(
                crate::QEMU_Q35_PROLOG_RAM_BASE,
                crate::QEMU_Q35_PROLOG_RAM_SIZE,
            );
            let shape = match entry_mode.unwrap() {
                Q35EntryMode::LoadAndJump => {
                    regions.push(writable.region(Kind::Image));
                    X86BodyShape::LoadAndJump {
                        execution: writable,
                    }
                }
                Q35EntryMode::XipAlias => {
                    let alias = span(
                        crate::QEMU_Q35_XIP_ALIAS_VADDR,
                        crate::QEMU_Q35_XIP_ALIAS_SIZE,
                    );
                    regions.push(alias.region(Kind::Image));
                    X86BodyShape::XipAlias { alias }
                }
            };
            regions.push(flash.region(Kind::Flash));
            regions.push(prolog_ram.region(Kind::Reserved));
            let layout = X86PrologBody {
                prolog,
                prolog_ram,
                shape,
                writable,
                heap,
                stack,
                boot_hart_id: policy.boot_hart_id,
                descriptor: EncodedLayout::encode(0, &regions).map_err(|e| e.to_string())?,
            };
            let script = layout.linker_script()?;
            let expected = layout.elf_expectations()?;
            let flat_capacity = layout.body_storage().size;
            let (region_size, slot_layout) = match slot_layout_kind {
                SlotLayoutKind::Plain => (policy.firmware_image.size, None),
                SlotLayoutKind::RoA | SlotLayoutKind::RoAB => {
                    let computed = compute_slot_layout(
                        crate::QEMU_Q35_PFLASH_SIZE,
                        crate::QEMU_Q35_PROLOG_SIZE,
                        slot_layout_kind,
                    )?;
                    flash_image_size = crate::QEMU_Q35_PFLASH_SIZE;
                    flash_ffs_offset = computed.ro_offset;
                    (computed.region_size, computed.slot_layout)
                }
            };
            prolog_body_flash = Some(layout.flash_config(region_size, slot_layout)?);
            (script, expected, layout.body_entry(), flat_capacity)
        }
        QemuLink::X86 { flash, .. } => {
            regions.push(flash.region(Kind::Image));
            regions.push(flash.region(Kind::Flash));
            regions.push(policy.firmware_image.region(Kind::Firmware));
            let descriptor = EncodedLayout::encode(0, &regions).map_err(|e| e.to_string())?;
            let script = qemu_q35_linker_script(
                policy.platform,
                flash,
                writable,
                heap,
                stack,
                policy.boot_hart_id,
                &descriptor,
            )?;
            let expected = Expectations {
                architecture: if policy.platform == Platform::X86 {
                    Architecture::X86
                } else {
                    Architecture::X86_64
                },
                elf64: policy.platform != Platform::X86,
                little_endian: true,
                stored: vec![flash],
                runtime: vec![flash, writable],
                identity_mapping: false,
                entry: Some(0xffff_fff0),
                copy: None,
                descriptor: Some(Descriptor {
                    section: ".fstart.layout".into(),
                    start_symbol: "_fstart_layout_start".into(),
                    end_symbol: "_fstart_layout_end".into(),
                    bytes: descriptor.as_bytes().to_vec(),
                    reservation: flash,
                }),
                stored_flags: None,
                symbols: std::collections::BTreeMap::from([
                    ("_stack_bottom".into(), stack.base),
                    ("_stack_top".into(), stack.end()?),
                    ("_FSTART_HEAP".into(), heap.base),
                ]),
                stack_audit: None,
            };
            expected.validate().map_err(|e| e.to_string())?;
            (script, expected, flash.base, flash.size)
        }
    };
    let flash_steps = flash_steps(
        machine,
        &policy,
        flash_image_size,
        flash_ffs_offset,
        prolog_body_flash,
    );
    let mut features = vec![policy.bundle.into()];
    if payload == "linux" {
        features.push("payload-linux".into());
    } else if payload == "uefi" {
        features.push("payload-uefi".into());
    } else if coreboot {
        features.push("payload-coreboot".into());
    }
    let security = if policy.default_security {
        fstart_core::default_security_config()
    } else {
        crate::qemu_virt_security_config()
    };
    let assembly_payload = if payload == "halt" {
        None
    } else if coreboot {
        Some(fstart_core::x86_coreboot_payload(
            crate::compression::PAYLOAD,
        ))
    } else if let Some(p) = linux {
        Some(PayloadConfig {
            kind: PayloadKind::LinuxBoot,
            kernel_file: Some(hstr(p.kernel_file)),
            kernel_load_addr: Some(p.kernel_addr),
            x86_zero_page_addr: None,
            fdt: match p.dtb_override {
                Some(name) => FdtSource::Override(hstr(name)),
                None => FdtSource::Platform,
            },
            dtb_addr: Some(p.dtb_addr),
            src_dtb_addr: None,
            bootargs: Some(hstr(p.bootargs)),
            print_x86_mtrrs: false,
            compression: crate::compression::PAYLOAD,
            firmware: Some(FirmwareConfig {
                kind: FirmwareKind::RiscvDynamicFirmware,
                file: hstr(p.firmware_file),
                load_addr: p.firmware_addr,
            }),
            fit_file: None,
            fit_config: None,
            fit_parse: None,
        })
    } else {
        Some(PayloadConfig {
            kind: PayloadKind::UefiPayload,
            kernel_file: None,
            kernel_load_addr: None,
            x86_zero_page_addr: None,
            fdt: FdtSource::Platform,
            dtb_addr: None,
            src_dtb_addr: None,
            bootargs: None,
            print_x86_mtrrs: false,
            compression: crate::compression::PAYLOAD,
            firmware: policy.linux.as_ref().map(|p| FirmwareConfig {
                kind: FirmwareKind::RiscvDynamicFirmware,
                file: hstr(p.firmware_file),
                load_addr: p.firmware_addr,
            }),
            fit_file: None,
            fit_config: None,
            fit_parse: None,
        })
    };
    let assembly = Assembly {
        platform: policy.platform,
        memory: policy.memory,
        flash: None,
        bootstrap: if entry_mode.is_some() {
            vec![("stage".into(), BootstrapRole::Mainstage)]
        } else {
            vec![]
        },
        stages: StageLayout::Monolithic(MonolithicConfig {
            external: false,
            build: StageBuildConfig {
                firmware_image: Some(FirmwareImageConfig {
                    temp_ram_buffer: None,
                }),
                verify_firmware: true,
                payload: true,
                fdt: policy.fdt,
                pci: policy.pci,
                ..Default::default()
            },
            load_addr: load_address,
            data_addr: match policy.link {
                QemuLink::Xip { writable, .. } => Some(writable.base),
                QemuLink::X86 { ram, .. } => Some(ram.base),
            },
            stack_size: stack.size as u32,
            heap_size: Some(heap.size as u32),
        }),
        security,
        payload: assembly_payload,
        microcode: None,
        data_assets: vec![],
        file_assets: vec![],
        file_alignments: if entry_mode.is_some() {
            vec![FileAlignment {
                file: "stage".into(),
                alignment: 4096,
            }]
        } else {
            vec![]
        },
        smm: machine
            .is_q35()
            .then(|| fstart_image_build::build_plan::SmmFfsImage {
                unit: "smm".into(),
                amd_tseg_check: None,
            }),
        full_flash_image: policy.full_flash_image,
        boot_image_format: BootImageFormat::None,
        boot_hart_id: policy.boot_hart_id,
        build: BoardBuildPolicy {
            firmware_image: FirmwareImagePolicy::memory_mapped(
                policy.firmware_image.base,
                policy.firmware_image.size,
            ),
            flash_image: policy
                .flash_image
                .map(|f| FirmwareImagePolicy::memory_mapped(f.base, f.size)),
            ..Default::default()
        },
    };
    let inputs = match (keep_firmware, &policy.linux) {
        // The payload ELF; the assembler enforces what actually fits.
        _ if coreboot => vec![InputFile {
            name: "kernel".into(),
            default: None,
            capacity: policy.firmware_image.size,
        }],
        (true, Some(p)) => {
            let mut inputs = vec![];
            if linux.is_some() {
                inputs.push(InputFile {
                    name: "kernel".into(),
                    default: Some(p.kernel_file.into()),
                    capacity: p.kernel_capacity,
                });
            }
            inputs.push(InputFile {
                name: "firmware".into(),
                default: Some(p.firmware_file.into()),
                capacity: p.firmware_capacity,
            });
            inputs
        }
        _ => vec![],
    };
    // x86_64 links a static non-PIE image with a large code model, matching
    // the retired BoardConfig builds and the Intel family plan.
    let rustflags = if policy.target.starts_with("x86_64") {
        vec![
            "-Zub-checks=no".into(),
            "-Crelocation-model=static".into(),
            "-Ccode-model=large".into(),
            "-Zplt=yes".into(),
            "--cfg".into(),
            "sha1_backend=\"soft\"".into(),
            "--cfg".into(),
            "sha2_backend=\"soft\"".into(),
            "--cfg".into(),
            "sha2_backend_soft=\"compact\"".into(),
        ]
    } else {
        vec![
            "-Zub-checks=no".into(),
            "--cfg".into(),
            "sha1_backend=\"soft\"".into(),
            "--cfg".into(),
            "sha2_backend=\"soft\"".into(),
            "--cfg".into(),
            "sha2_backend_soft=\"compact\"".into(),
        ]
    };
    // Q35 carries a standalone SMM image producer like the Intel family plan:
    // the board crate binds its handler via `smm_bin!` and the monolithic
    // stage embeds the image through `FSTART_SMM_IMAGE`.
    let mut units = vec![];
    if machine.is_q35() {
        units.push(
            SmmUnit {
                name: "smm".into(),
                platform: policy.platform,
                features: vec!["smm".into(), "bundle-smm".into()],
                // Direct relative calls; absolute cross-section references
                // are audited.
                relocation: SmmRelocation::Static,
                environment_values: BTreeMap::new(),
                image: fstart_image_build::smm_image::ImageOptions {
                    entry_count: 8,
                    stack_size: 0x400,
                    coreboot_module_args: false,
                    coreboot_header: false,
                },
            }
            .into(),
        );
    }
    units.push(CompilationUnit {
        name: "stage".into(),
        cargo_target: CargoTarget::BoardBinary,
        target: policy.target.into(),
        features,
        build_std: Some("core,alloc".into()),
        rustflags,
        release_only: false,
        linker_script: Some(linker_script),
        environment_values: BTreeMap::new(),
        bindings: vec![],
        file_bindings: vec![],
        board_features: vec![],
        output: UnitOutput::Executable {
            expectations,
            load_address,
            flat_capacity,
        },
    });
    let plan = BuildPlan {
        options: Default::default(),
        payload: payload.clone(),
        units,
        stages: vec!["stage".into()],
        platform: assembly.platform,
        images: core::iter::once(assembly.into())
            .chain(flash_steps)
            .collect(),
        inputs,
        run: Some(run),
    };
    plan.order()?;
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn xip_presets_keep_payload_ranges_and_direct_arm_linux_contract() {
        use fstart_core::layout::{Layout, RegionKind as Kind};
        for (machine, flash, writable, stack, heap, dtb) in [
            (
                VirtMachine::Riscv64,
                0x2000_0000,
                0x8100_0000,
                0x0010_0000,
                0x0004_0000,
                0x87f0_0000,
            ),
            (
                VirtMachine::Armv7,
                0,
                0x4020_0000,
                0x0004_0000,
                0x0004_0000,
                0x40f0_0000,
            ),
        ] {
            for payload in ["halt", "linux", "uefi"] {
                let resolved = resolve(
                    machine,
                    BuildSelection {
                        payload: Some(payload.into()),
                        ..Default::default()
                    },
                );
                if matches!(machine, VirtMachine::Armv7) && payload == "uefi" {
                    let err = resolved.unwrap_err();
                    assert!(err.is_unsupported_payload());
                    assert!(err.message().contains("does not support UEFI"));
                    continue;
                }
                let plan = resolved.unwrap();
                let unit = &plan.units[0];
                let UnitOutput::Executable {
                    expectations,
                    load_address,
                    ..
                } = &unit.output
                else {
                    panic!("not executable")
                };
                assert!(expectations.copy.is_none());
                assert_eq!(*load_address, flash);
                assert_eq!(expectations.runtime[1].base, writable);
                let layout =
                    Layout::parse(&expectations.descriptor.as_ref().unwrap().bytes).unwrap();
                let firmware = layout.region(Kind::Firmware).unwrap();
                if matches!(machine, VirtMachine::Riscv64) {
                    assert_eq!((firmware.base, firmware.size), (flash, 0x0200_0000));
                } else {
                    assert_eq!((firmware.base, firmware.size), (0x0400_0000, 0x0400_0000));
                }
                assert_eq!(layout.region(Kind::Stack).unwrap().size, stack);
                assert_eq!(layout.region(Kind::Heap).unwrap().size, heap);
                assert_eq!(
                    unit.features[0],
                    if matches!(machine, VirtMachine::Armv7) {
                        "bundle-armv7"
                    } else {
                        "bundle-riscv64"
                    }
                );
                if payload == "halt" {
                    assert!(plan.inputs.is_empty());
                    assert!(plan.ffs_assembly().unwrap().payload.is_none());
                    assert!(layout.region(Kind::DeviceTree).is_none());
                    continue;
                }
                assert_eq!(
                    layout.region(Kind::DeviceTree).unwrap().base,
                    if payload == "uefi" { 0x80f0_0000 } else { dtb }
                );
                assert_eq!(layout.region(Kind::DeviceTree).unwrap().size, 0x10000);
                assert_eq!(layout.region(Kind::Payload).is_some(), payload == "linux");
                let external_runtime = matches!(machine, VirtMachine::Riscv64);
                assert_eq!(
                    layout.region(Kind::PayloadFirmware).is_some(),
                    external_runtime
                );
                assert_eq!(
                    plan.inputs.iter().any(|i| i.name == "firmware"),
                    external_runtime
                );
                assert_eq!(
                    plan.ffs_assembly()
                        .unwrap()
                        .payload
                        .as_ref()
                        .unwrap()
                        .firmware
                        .is_some(),
                    external_runtime
                );
            }
        }
    }

    #[test]
    fn new_machines_keep_legacy_load_stack_heap_and_firmware_windows() {
        use fstart_core::layout::{Layout, RegionKind as Kind};
        for (machine, load, stack_size, heap_size, firmware, bundle) in [
            (
                VirtMachine::Q35,
                0x0100_0000,
                0x0040_0000,
                0x0020_0000,
                None,
                "bundle-q35",
            ),
            (
                VirtMachine::Sbsa,
                0x100_0010_0000,
                0x04_0000,
                0x04_0000,
                Some((0x1010_0000, 0x0ff0_0000)),
                "bundle-aarch64",
            ),
            (
                VirtMachine::SifiveU,
                0x8000_0000,
                0x04_0000,
                0x04_0000,
                Some((0x8000_0000, 0x0100_0000)),
                "bundle-riscv64",
            ),
        ] {
            let plan = resolve(
                machine,
                BuildSelection {
                    payload: Some("halt".into()),
                    ..Default::default()
                },
            )
            .unwrap();
            // Q35 now carries an `smm` producer unit ahead of the stage.
            let unit = plan.units.iter().find(|u| u.name == "stage").unwrap();
            let UnitOutput::Executable {
                expectations,
                load_address,
                ..
            } = &unit.output
            else {
                panic!("not executable")
            };
            assert_eq!(*load_address, load);
            assert_eq!(unit.features[0], bundle);
            let layout = Layout::parse(&expectations.descriptor.as_ref().unwrap().bytes).unwrap();
            assert_eq!(layout.region(Kind::Stack).unwrap().size, stack_size);
            assert_eq!(layout.region(Kind::Heap).unwrap().size, heap_size);
            match firmware {
                Some(expected) => {
                    let window = layout.region(Kind::Firmware).unwrap();
                    assert_eq!((window.base, window.size), expected);
                }
                None => {
                    // Split prolog+body q35 does not bake RO's flash offset into
                    // the body; the RO prolog block supplies the active window.
                    assert!(layout.region(Kind::Firmware).is_none());
                }
            }
            assert!(plan.ffs_assembly().unwrap().payload.is_none());
            assert!(plan.inputs.is_empty());
            // Stack and heap stay inside the writable reservation with the
            // heap directly below the stack at its top.
            let writable = layout.region(Kind::Writable).unwrap();
            let stack = layout.region(Kind::Stack).unwrap();
            let heap = layout.region(Kind::Heap).unwrap();
            assert_eq!(stack.base + stack.size, writable.base + writable.size);
            assert_eq!(heap.base + heap.size, stack.base);
            if matches!(machine, VirtMachine::Q35) {
                assert!(
                    plan.units
                        .iter()
                        .all(|unit| unit.environment_values.is_empty())
                );
                // Top 16 MiB of low RAM is reserved for TSEG: firmware
                // statics must end below it so locking SMRAM cannot hide
                // the stack (see the `ram` span in `qemu_policy`).
                assert_eq!(stack.base + stack.size, 0x3f00_0000);
                let prolog_ram = layout.region(Kind::Reserved).unwrap();
                assert_eq!(
                    (prolog_ram.base, prolog_ram.size),
                    (
                        crate::QEMU_Q35_PROLOG_RAM_BASE,
                        crate::QEMU_Q35_PROLOG_RAM_SIZE
                    )
                );
                let flash_step = plan
                    .images
                    .iter()
                    .find_map(|step| match &step.operation {
                        ImageOperation::X86Flash(op) => Some(op),
                        _ => None,
                    })
                    .unwrap();
                let prolog_body = flash_step.prolog_body.as_ref().unwrap();
                assert_eq!(
                    prolog_body.prolog_ram,
                    span(
                        crate::QEMU_Q35_PROLOG_RAM_BASE,
                        crate::QEMU_Q35_PROLOG_RAM_SIZE
                    )
                );
                assert_eq!(
                    prolog_body.region_size,
                    crate::QEMU_Q35_PROLOG_BASE - 0xff10_0000
                );
            }
        }
    }

    #[test]
    fn q35_protected_mode_builds_i686_without_uefi() {
        let plan = resolve(VirtMachine::Q35ProtectedMode, BuildSelection::default()).unwrap();
        assert!(
            plan.units
                .iter()
                .all(|unit| unit.target == "i686-unknown-none"
                    && unit.build_std.as_deref() == Some("core,alloc"))
        );
        let stage = plan.units.iter().find(|u| u.name == "stage").unwrap();
        let UnitOutput::Executable { expectations, .. } = &stage.output else {
            panic!("not executable")
        };
        assert!(!expectations.elf64);
        assert!(
            resolve(
                VirtMachine::Q35ProtectedMode,
                BuildSelection {
                    payload: Some("uefi".into()),
                    ..Default::default()
                }
            )
            .is_err()
        );
    }

    #[test]
    // The machines with the legacy Linux defaults are a list of one.
    #[allow(clippy::single_element_loop)]
    fn new_machine_payload_selection_matches_legacy_contract() {
        use fstart_core::layout::{Layout, RegionKind as Kind};
        // SBSA is halt-only; q35 rejects direct Linux like the legacy plan.
        for (machine, payload) in [
            (VirtMachine::Sbsa, "linux"),
            (VirtMachine::Sbsa, "uefi"),
            (VirtMachine::Q35, "linux"),
        ] {
            assert!(
                resolve(
                    machine,
                    BuildSelection {
                        payload: Some(payload.into()),
                        ..Default::default()
                    }
                )
                .is_err()
            );
        }
        // q35 UEFI keeps the legacy empty payload config: no kernel, DTB or
        // firmware files, only the OpenSBI firmware on the RISC-V machines.
        let uefi = resolve(
            VirtMachine::Q35,
            BuildSelection {
                payload: Some("uefi".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let uefi_stage = uefi.units.iter().find(|u| u.name == "stage").unwrap();
        assert!(uefi_stage.features.contains(&"payload-uefi".to_string()));
        let payload = uefi.ffs_assembly().unwrap().payload.as_ref().unwrap();
        assert!(matches!(payload.kind, PayloadKind::UefiPayload));
        assert!(payload.firmware.is_none());
        assert!(uefi.inputs.is_empty());
        for machine in [VirtMachine::SifiveU] {
            // The legacy Linux defaults survive: kernel plus OpenSBI firmware
            // at the historic DRAM addresses with the SIF0 bootargs.
            let linux = resolve(
                machine,
                BuildSelection {
                    payload: None,
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(linux.payload, "linux");
            let payload = linux.ffs_assembly().unwrap().payload.clone().unwrap();
            assert!(matches!(payload.kind, PayloadKind::LinuxBoot));
            assert_eq!(payload.kernel_file.unwrap().as_str(), "Image-riscv64");
            assert_eq!(payload.kernel_load_addr, Some(0x8400_0000));
            assert_eq!(payload.dtb_addr, Some(0x8f00_0000));
            assert_eq!(
                payload.bootargs.unwrap().as_str(),
                "console=ttySIF0 earlycon=sbi"
            );
            let firmware = payload.firmware.unwrap();
            assert!(matches!(firmware.kind, FirmwareKind::RiscvDynamicFirmware));
            assert_eq!(firmware.load_addr, 0x8300_0000);
            assert!(linux.inputs.iter().any(|i| i.name == "kernel"));
            assert!(linux.inputs.iter().any(|i| i.name == "firmware"));
            let UnitOutput::Executable { expectations, .. } = &linux.units[0].output else {
                panic!("not executable")
            };
            let layout = Layout::parse(&expectations.descriptor.as_ref().unwrap().bytes).unwrap();
            assert_eq!(layout.region(Kind::DeviceTree).unwrap().base, 0x8f00_0000);
            // UEFI keeps the OpenSBI firmware file like the legacy override.
            let uefi = resolve(
                machine,
                BuildSelection {
                    payload: Some("uefi".into()),
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(
                uefi.ffs_assembly()
                    .unwrap()
                    .payload
                    .as_ref()
                    .unwrap()
                    .firmware
                    .is_some()
            );
        }
    }

    #[test]
    fn relocated_single_unit_has_distinct_storage_execution_and_writable_ranges() {
        let plan = resolve(
            VirtMachine::Aarch64,
            BuildSelection {
                payload: Some("halt".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(plan.order().unwrap().len(), 1);
        let UnitOutput::Executable { expectations, .. } = &plan.units[0].output else {
            panic!("not executable")
        };
        assert_eq!(expectations.stored[0].base, 0);
        assert_eq!(
            expectations.copy.as_ref().unwrap().execution.base,
            0x4040_0000
        );
        assert_eq!(expectations.runtime[1].base, 0x4080_0000);
        assert!(plan.units[0].bindings.is_empty());
        assert!(plan.inputs.is_empty());
    }

    #[test]
    fn q35_entry_modes_share_compilation_inputs_and_reject_other_machines() {
        let default_plan = resolve(VirtMachine::Q35, BuildSelection::default()).unwrap();
        let mut xip_sel = BuildSelection::default();
        xip_sel.set_option("entry-mode", "xip-alias");
        let xip_plan = resolve(VirtMachine::Q35, xip_sel.clone()).unwrap();

        let default_stage = default_plan
            .units
            .iter()
            .find(|u| u.name == "stage")
            .unwrap();
        let xip_stage = xip_plan.units.iter().find(|u| u.name == "stage").unwrap();
        assert_eq!(default_stage.target, xip_stage.target);
        assert_eq!(default_stage.features, xip_stage.features);
        assert_eq!(default_stage.rustflags, xip_stage.rustflags);
        assert_eq!(
            default_stage.environment_values,
            xip_stage.environment_values
        );
        assert_ne!(default_stage.linker_script, xip_stage.linker_script);

        let UnitOutput::Executable {
            load_address: xip_load,
            expectations: xip_exp,
            ..
        } = &xip_stage.output
        else {
            panic!("not executable");
        };
        assert_eq!(*xip_load, crate::QEMU_Q35_XIP_ALIAS_VADDR);
        assert_eq!(xip_exp.stored.len(), 2);

        assert!(resolve(VirtMachine::Q35ProtectedMode, xip_sel.clone()).is_err());
        assert!(resolve(VirtMachine::Riscv64, xip_sel).is_err());

        let mut bad = BuildSelection::default();
        bad.set_option("entry-mode", "unknown");
        assert!(resolve(VirtMachine::Q35, bad).is_err());
    }

    #[test]
    fn q35_slot_layouts_keep_compilation_units_identical_and_use_pflash() {
        for mode in ["load-and-jump", "xip-alias"] {
            let mut plain_sel = BuildSelection::default();
            plain_sel.set_option("entry-mode", mode);
            plain_sel.set_option("layout", "plain");
            let plain = resolve(VirtMachine::Q35, plain_sel).unwrap();
            let plain_units = serde_json::to_value(&plain.units).unwrap();

            for layout in ["ro-a", "ro-a-b"] {
                let mut sel = BuildSelection::default();
                sel.set_option("entry-mode", mode);
                sel.set_option("layout", layout);
                let plan = resolve(VirtMachine::Q35, sel).unwrap();
                assert_eq!(
                    serde_json::to_value(&plan.units).unwrap(),
                    plain_units,
                    "units differed for mode={mode} layout={layout}"
                );
                assert_eq!(plan.stages, plain.stages);
                let run = plan.run.as_ref().unwrap();
                assert!(
                    matches!(
                        run.media.as_slice(),
                        [RunMedia::Pflash {
                            unit: 0,
                            size,
                            readonly: false,
                            ..
                        }] if *size == crate::QEMU_Q35_PFLASH_SIZE
                    ),
                    "expected writable 8 MiB pflash for {layout}"
                );
            }
        }
        let mut ro_ab = BuildSelection::default();
        ro_ab.set_option("layout", "ro-a-b");
        assert!(resolve(VirtMachine::Q35ProtectedMode, ro_ab.clone()).is_err());
        assert!(resolve(VirtMachine::Riscv64, ro_ab).is_err());

        let mut bad = BuildSelection::default();
        bad.set_option("layout", "bogus");
        assert!(resolve(VirtMachine::Q35, bad).is_err());
    }
}
