//! The machines whose flash or ROM image executes in place, or relocates
//! itself from there, and which boot from a device tree or as BL33: the virt
//! presets, sbsa-ref and sifive_u.

use super::{boot_tests, region, span, stack_heap, strings};
use crate::facts::VirtMachine;
use crate::sbsa::QEMU_SBSA_FFS_OFFSET;
use fstart_core::layout::RegionKind as Kind;
use fstart_core::*;
use fstart_image_build::{
    build_plan::{
        BootImageFormat, BuildPlan, FfsAssembly as Assembly, ImageStep, InputFile, StageUnit,
        UnitOutput,
    },
    layout::EncodedLayout,
    linker::{Xip, resolved_xip},
    plan::{BuildSelection, PlanError, Span},
    run::{RunArtifact, RunDisk, RunMedia, RunRecipe},
};
extern crate std;
use std::{
    string::{String, ToString},
    vec,
    vec::Vec,
};

/// A machine's link geometry, payload placement and launch recipe.
pub(super) struct Machine {
    platform: Platform,
    bundle: &'static str,
    boot_hart_id: u32,
    default_payload: &'static str,
    /// The whole flash device or preloaded image.
    flash: Span,
    /// The part of `flash` the stage is linked into.
    image: Span,
    /// The part of `flash` the stage finds the FFS in.
    firmware: Span,
    /// The image fills the flash device.
    full_flash: bool,
    /// RAM the stage relocates itself to, if it does not execute in place.
    execution: Option<Span>,
    writable: Span,
    stack_size: u64,
    heap_size: u64,
    memory: Vec<MemoryRegion>,
    pci: bool,
    fdt: bool,
    /// The secure or M-mode runtime a payload starts under.
    runtime: Option<Runtime>,
    linux: Option<Linux>,
    uefi: Option<Uefi>,
    run: RunRecipe,
}

#[derive(Clone, Copy)]
struct Runtime {
    window: Span,
    kind: FirmwareKind,
    file: &'static str,
}

#[derive(Clone, Copy)]
struct Linux {
    kernel: Span,
    file: &'static str,
    bootargs: Option<&'static str>,
    dtb: Span,
}

struct Uefi {
    dtb: Option<Span>,
}

/// One backend-free PCI function on the virt-class machines, so every
/// normal boot exercises ECAM enumeration and BAR assignment.
const PCI_TEST_DEVICE: &str = "virtio-scsi-pci,id=fstart-pci-test";

const DTB_SIZE: u64 = 0x1_0000;

/// The FFS image split over the two 64-MiB flash banks of the Arm machines.
fn arm_banks() -> Vec<RunMedia> {
    vec![RunMedia::SplitPflash {
        artifact: RunArtifact::Step(ImageStep::FFS.into()),
        bank_size: 64 * 1024 * 1024,
    }]
}

fn recipe(machine: VirtMachine, qemu: &str, model: &str, media: Vec<RunMedia>) -> RunRecipe {
    RunRecipe {
        qemu: qemu.into(),
        machine: model.into(),
        cpu: None,
        accel_kvm: false,
        memory: None,
        smp: None,
        nographic: true,
        media,
        devices: strings(&[PCI_TEST_DEVICE]),
        args: strings(&["-no-reboot"]),
        disk: Some(RunDisk::Nvme),
        tpm: None,
        tests: boot_tests::boot_tests(machine),
    }
}

fn virt_memory(flash: Span, writable: Span) -> Vec<MemoryRegion> {
    vec![
        region("flash", flash, RegionKind::Rom),
        region("stage-reservation", writable, RegionKind::Ram),
    ]
}

/// One physical 32-MiB bank: the stage and the FFS behind it are packed at
/// their actual size.
pub(super) fn riscv64() -> Machine {
    let flash = span(0x2000_0000, 0x0200_0000);
    let writable = span(0x8100_0000, 0x0040_0000);
    Machine {
        platform: Platform::Riscv64,
        bundle: "bundle-riscv64",
        boot_hart_id: 0,
        default_payload: "linux",
        flash,
        image: flash,
        firmware: flash,
        full_flash: true,
        execution: None,
        writable,
        stack_size: 0x0010_0000,
        heap_size: 0x0004_0000,
        memory: virt_memory(flash, writable),
        pci: true,
        fdt: true,
        runtime: Some(Runtime {
            window: span(0x8010_0000, 0x0020_0000),
            kind: FirmwareKind::RiscvDynamicFirmware,
            file: "fw_dynamic.bin",
        }),
        linux: Some(Linux {
            kernel: span(0x8200_0000, 0x0400_0000),
            file: "Image",
            bootargs: None,
            dtb: span(0x87f0_0000, DTB_SIZE),
        }),
        uefi: Some(Uefi {
            dtb: Some(span(0x80f0_0000, DTB_SIZE)),
        }),
        run: RunRecipe {
            args: strings(&["-bios", "none", "-no-reboot"]),
            ..recipe(
                VirtMachine::Riscv64,
                "qemu-system-riscv64",
                "virt",
                vec![RunMedia::Pflash {
                    artifact: RunArtifact::Step(ImageStep::FFS.into()),
                    unit: 0,
                    size: 32 * 1024 * 1024,
                    readonly: false,
                }],
            )
        },
    }
}

/// Two physical 64-MiB banks: the stage in the first, the FFS in the second.
pub(super) fn armv7() -> Machine {
    let flash = span(0, 0x0800_0000);
    let writable = span(0x4020_0000, 0x0010_0000);
    Machine {
        platform: Platform::Armv7,
        bundle: "bundle-armv7",
        boot_hart_id: 0,
        default_payload: "linux",
        flash,
        image: span(0, 0x0400_0000),
        firmware: span(0x0400_0000, 0x0400_0000),
        full_flash: true,
        execution: None,
        writable,
        stack_size: 0x0004_0000,
        heap_size: 0x0004_0000,
        memory: virt_memory(flash, writable),
        pci: true,
        fdt: true,
        runtime: None,
        linux: Some(Linux {
            kernel: span(0x4100_0000, 0x0400_0000),
            file: "zImage",
            bootargs: None,
            dtb: span(0x40f0_0000, DTB_SIZE),
        }),
        uefi: None,
        run: RunRecipe {
            cpu: Some("cortex-a15".into()),
            ..recipe(
                VirtMachine::Armv7,
                "qemu-system-arm",
                "virt,highmem-ecam=off",
                arm_banks(),
            )
        },
    }
}

/// Banked like [`armv7`]; the stage relocates itself to RAM.
pub(super) fn aarch64() -> Machine {
    let flash = span(0, 0x0800_0000);
    let writable = span(0x4080_0000, 0x0080_0000);
    let dtb = span(0x4010_0000, DTB_SIZE);
    Machine {
        platform: Platform::Aarch64,
        bundle: "bundle-aarch64",
        boot_hart_id: 0,
        default_payload: "linux",
        flash,
        image: span(0, 0x0400_0000),
        firmware: span(0x0400_0000, 0x0400_0000),
        full_flash: true,
        execution: Some(span(0x4040_0000, 0x0040_0000)),
        writable,
        stack_size: 0x0030_0000,
        heap_size: 0x0010_0000,
        memory: virt_memory(flash, writable),
        pci: true,
        fdt: true,
        runtime: Some(Runtime {
            window: span(0x0e09_0000, 0x0020_0000),
            kind: FirmwareKind::ArmTrustedFirmware,
            file: "bl31.bin",
        }),
        linux: Some(Linux {
            kernel: span(0x4100_0000, 0x0400_0000),
            file: "Image",
            bootargs: None,
            dtb,
        }),
        uefi: Some(Uefi { dtb: Some(dtb) }),
        run: RunRecipe {
            cpu: Some("cortex-a72".into()),
            ..recipe(
                VirtMachine::Aarch64,
                "qemu-system-aarch64",
                "virt,secure=on,virtualization=on,gic-version=3",
                arm_banks(),
            )
        },
    }
}

/// BL33 in the second flash, started by TF-A in the first.
pub(super) fn sbsa() -> Machine {
    let flash = span(0x1000_0000, 0x1000_0000);
    Machine {
        platform: Platform::Aarch64,
        bundle: "bundle-aarch64",
        boot_hart_id: 0,
        default_payload: "halt",
        flash,
        image: span(flash.base, QEMU_SBSA_FFS_OFFSET),
        firmware: span(
            flash.base + QEMU_SBSA_FFS_OFFSET,
            flash.size - QEMU_SBSA_FFS_OFFSET,
        ),
        full_flash: true,
        execution: Some(span(0x100_0010_0000, 0x0040_0000)),
        writable: span(0x100_0050_0000, 0x0080_0000),
        stack_size: 0x10_0000,
        heap_size: 0x10_0000,
        memory: vec![
            region("flash", flash, RegionKind::Rom),
            region("ram", span(0x100_0000_0000, 0x4000_0000), RegionKind::Ram),
        ],
        pci: true,
        fdt: false,
        runtime: None,
        linux: None,
        uefi: Some(Uefi { dtb: None }),
        run: RunRecipe {
            cpu: Some("max".into()),
            args: vec![],
            ..recipe(
                VirtMachine::Sbsa,
                "qemu-system-aarch64",
                "sbsa-ref",
                vec![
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
            )
        },
    }
}

/// QEMU loads the image to the start of DRAM.
pub(super) fn sifive_u() -> Machine {
    let image = span(0x8000_0000, 0x0100_0000);
    Machine {
        platform: Platform::Riscv64,
        bundle: "bundle-riscv64",
        boot_hart_id: 1,
        default_payload: "linux",
        flash: image,
        image,
        firmware: image,
        full_flash: false,
        execution: None,
        // Compact like the RISC-V virt preset: QEMU places its DTB near the
        // top of RAM, so the linked running span must not cover the upper
        // DRAM slack.
        writable: span(0x8100_0000, 0x0040_0000),
        stack_size: 0x4_0000,
        heap_size: 0x4_0000,
        memory: vec![region(
            "dram",
            span(0x8000_0000, 0x4000_0000),
            RegionKind::Ram,
        )],
        pci: false,
        fdt: true,
        runtime: Some(Runtime {
            window: span(0x8300_0000, 0x0100_0000),
            kind: FirmwareKind::RiscvDynamicFirmware,
            file: "fw_dynamic.bin",
        }),
        linux: Some(Linux {
            kernel: span(0x8400_0000, 0x0b00_0000),
            file: "Image-riscv64",
            bootargs: Some("console=ttySIF0 earlycon=sbi"),
            dtb: span(0x8f00_0000, DTB_SIZE),
        }),
        uefi: Some(Uefi { dtb: None }),
        run: RunRecipe {
            memory: Some("1G".into()),
            devices: vec![],
            args: vec![],
            ..recipe(
                VirtMachine::SifiveU,
                "qemu-system-riscv64",
                "sifive_u",
                vec![RunMedia::Bios {
                    artifact: RunArtifact::Step(ImageStep::FFS.into()),
                }],
            )
        },
    }
}

/// Where a build's payload, its runtime and its device tree go.
#[derive(Default)]
struct Payload {
    feature: Option<&'static str>,
    linux: Option<Linux>,
    runtime: Option<Runtime>,
    dtb: Option<Span>,
}

impl Machine {
    fn payload(&self, name: &str) -> Result<Payload, PlanError> {
        Ok(match (name, self.linux, &self.uefi) {
            ("halt", ..) => Payload::default(),
            ("linux", Some(linux), _) => Payload {
                feature: Some("payload-linux"),
                linux: Some(linux),
                runtime: self.runtime,
                dtb: Some(linux.dtb),
            },
            ("uefi", _, Some(uefi)) => Payload {
                feature: Some("payload-uefi"),
                linux: None,
                runtime: self.runtime,
                dtb: uefi.dtb,
            },
            ("linux", ..) => {
                return Err(PlanError::unsupported_payload(
                    "this QEMU machine does not support Linux",
                ));
            }
            ("uefi", ..) => {
                return Err(PlanError::unsupported_payload(
                    "this QEMU machine does not support UEFI",
                ));
            }
            _ => {
                return Err(PlanError::unsupported_payload(
                    "this QEMU machine supports halt and, where available, Linux and UEFI",
                ));
            }
        })
    }
}

pub(super) fn resolve(machine: Machine, selection: BuildSelection) -> Result<BuildPlan, PlanError> {
    let name: String = (selection.payload).unwrap_or_else(|| machine.default_payload.into());
    let payload = machine.payload(&name)?;
    let (stack, heap) = stack_heap(machine.writable, machine.stack_size, machine.heap_size)?;
    let mut regions = vec![
        machine.image.region(Kind::Image),
        machine.writable.region(Kind::Writable),
        stack.region(Kind::Stack),
        heap.region(Kind::Heap),
        machine.flash.region(Kind::Flash),
        machine.firmware.region(Kind::Firmware),
    ];
    for (kind, range) in [
        (Kind::Execution, machine.execution),
        (Kind::Payload, payload.linux.map(|linux| linux.kernel)),
        (
            Kind::PayloadFirmware,
            payload.runtime.map(|runtime| runtime.window),
        ),
        (Kind::DeviceTree, payload.dtb),
    ] {
        regions.extend(range.map(|range| range.region(kind)));
    }
    let layout = Xip {
        platform: machine.platform,
        boot_image_format: BootImageFormat::None,
        boot_hart_id: machine.boot_hart_id,
        image: machine.image,
        execution: machine.execution,
        writable: machine.writable,
        heap,
        stack,
        descriptor: EncodedLayout::encode(0, &regions).map_err(|e| e.to_string())?,
    };
    let load_address = layout.code_reservation().base;
    let payload_config = payload.feature.map(|_| PayloadConfig {
        kind: payload.linux.map_or(PayloadKind::UefiPayload, |linux| {
            PayloadKind::LinuxBoot(LinuxPayload {
                kernel_file: Some(hstr(linux.file)),
                kernel_load_addr: linux.kernel.base,
                x86: None,
                bootargs: linux.bootargs.map(hstr),
            })
        }),
        fdt: FdtSource::Platform,
        dtb_addr: payload.dtb.map(|dtb| dtb.base),
        compression: crate::compression::PAYLOAD,
        firmware: payload.runtime.map(|runtime| FirmwareConfig {
            kind: runtime.kind,
            file: hstr(runtime.file),
            load_addr: runtime.window.base,
        }),
    });
    let input = |name: &str, file: &str, window: Span| InputFile {
        name: name.into(),
        default: Some(file.into()),
        capacity: window.size,
    };
    let inputs = (payload.linux.iter())
        .map(|linux| input("kernel", linux.file, linux.kernel))
        .chain((payload.runtime.iter()).map(|r| input("firmware", r.file, r.window)))
        .collect();
    let mapped = |window: Span| FirmwareImagePolicy::memory_mapped(window.base, window.size);
    let assembly = Assembly {
        platform: machine.platform,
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
                fdt: machine.fdt,
                pci: machine.pci,
                ..Default::default()
            },
            load_addr: load_address,
            data_addr: Some(machine.writable.base),
            stack_size: stack.size as u32,
            heap_size: Some(heap.size as u32),
        }),
        security: crate::qemu_virt_security_config(),
        payload: payload_config,
        microcode: None,
        data_assets: vec![],
        file_assets: vec![],
        stage_compression: None,
        file_alignments: vec![],
        smm: None,
        fsp: None,
        full_flash_image: machine.full_flash,
        boot_image_format: BootImageFormat::None,
        boot_hart_id: machine.boot_hart_id,
        build: BoardBuildPolicy {
            firmware_image: mapped(machine.firmware),
            flash_image: machine.full_flash.then(|| mapped(machine.flash)),
            ..Default::default()
        },
        memory: machine.memory,
    };
    let features = core::iter::once(machine.bundle)
        .chain(payload.feature)
        .map(Into::into)
        .collect();
    let plan = BuildPlan {
        options: Default::default(),
        payload: name,
        units: vec![
            StageUnit {
                name: "stage".into(),
                platform: machine.platform,
                features,
                codegen: &[],
                linker_script: resolved_xip(&layout)?,
                output: UnitOutput::Executable {
                    expectations: layout.elf_expectations()?,
                    load_address,
                    flat_capacity: machine.image.size,
                },
            }
            .into(),
        ],
        stages: vec!["stage".into()],
        platform: assembly.platform,
        images: vec![assembly.into()],
        inputs,
        run: Some(machine.run),
    };
    plan.order()?;
    Ok(plan)
}
