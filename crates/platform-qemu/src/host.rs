//! Concrete QEMU plans: what is common to the machines. The device tree and
//! BL33 machines are in [`xip`], the x86 one in [`q35`].
extern crate std;
use crate::facts::{VirtBoardFacts, VirtMachine};
use fstart_core::{MemoryRegion, RegionKind, hstr};
use fstart_image_build::{
    build_plan::BuildPlan,
    plan::{BuildSelection, HostPlan, PlanError, ResolvedPlan, Span},
};
use std::{
    string::{String, ToString},
    vec::Vec,
};

mod boot_tests;
mod q35;
mod xip;

/// Platform-owned `--option`s for QEMU plans.
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct QemuOptions {
    /// Entry mechanism for x86_64 `qemu-q35`: `load-and-jump` (default) or `xip-alias`.
    pub entry_mode: Option<String>,
    /// Flash slot layout for x86_64 `qemu-q35`: `plain` (default), `ro-a`, or `ro-a-b`.
    pub layout: Option<String>,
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

const fn span(base: u64, size: u64) -> Span {
    Span { base, size }
}

fn region(name: &str, window: Span, kind: RegionKind) -> MemoryRegion {
    MemoryRegion {
        name: hstr(name),
        base: window.base,
        size: window.size,
        kind,
    }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(ToString::to_string).collect()
}

/// Fixed heap and stack at the top of the writable reservation, stack last.
fn stack_heap(writable: Span, stack_size: u64, heap_size: u64) -> Result<(Span, Span), String> {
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
    if !matches!(machine, VirtMachine::Q35) {
        for (option, set) in [
            ("entry-mode", options.entry_mode.is_some()),
            ("layout", options.layout.is_some()),
        ] {
            if set {
                return Err(PlanError::unsupported_option(std::format!(
                    "{option} is only supported on qemu-q35"
                )));
            }
        }
    }
    match machine {
        VirtMachine::Q35 => q35::long_mode(selection, options),
        VirtMachine::Q35ProtectedMode => q35::protected_mode(selection),
        VirtMachine::Riscv64 => xip::resolve(xip::riscv64(), selection),
        VirtMachine::Armv7 => xip::resolve(xip::armv7(), selection),
        VirtMachine::Aarch64 => xip::resolve(xip::aarch64(), selection),
        VirtMachine::Sbsa => xip::resolve(xip::sbsa(), selection),
        VirtMachine::SifiveU => xip::resolve(xip::sifive_u(), selection),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fstart_core::*;
    use fstart_image_build::{
        build_plan::{ImageOperation, UnitOutput},
        run::*,
    };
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
                // the stack (see `q35::RAM`).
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
    #[expect(
        clippy::single_element_loop,
        reason = "the machines with the legacy Linux defaults are a list of one"
    )]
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
            let PayloadKind::LinuxBoot(kernel) = payload.kind else {
                panic!("expected Linux")
            };
            assert_eq!(kernel.kernel_file.unwrap().as_str(), "Image-riscv64");
            assert_eq!(kernel.kernel_load_addr, 0x8400_0000);
            assert_eq!(payload.dtb_addr, Some(0x8f00_0000));
            assert_eq!(
                kernel.bootargs.unwrap().as_str(),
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
