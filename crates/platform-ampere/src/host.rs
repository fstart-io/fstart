//! The build plan: one stage, loaded by TF-A at a fixed address, and a flash
//! image of the machine's own firmware with that stage as its BL33.

extern crate std;

use crate::ac01::{
    Ac01Board, BL33, HOB, acpi, hob, memory::SECURE_DRAM_BASE, pcie::RootComplex,
    topology::Topology,
};
use fstart_core::Platform;
use fstart_core::layout::RegionKind;
use fstart_image_build::{
    acpi::{AcpiBaseline, AcpiOutcome, HostAcpi},
    ampere::AmpereFlash,
    build_plan::{ImageOperation, ImageStep, InputFile, StageUnit, UnitOutput},
    layout::EncodedLayout,
    linker::{RamStage, resolved_ram_stage},
    plan::{BuildSelection, HostPlan, NoOptions, PlanError, ResolvedPlan, Span},
};
use std::{
    string::{String, ToString},
    vec,
    vec::Vec,
};

const UNIT: &str = "stage";
/// The PCI allocator keeps its window plans on the stack.
const STACK_SIZE: u64 = 1024 * 1024;
const HEAP_SIZE: u64 = 3 * 1024 * 1024;

pub struct Plan<B>(core::marker::PhantomData<B>);

impl<B: Ac01Board> HostPlan<B> for Plan<B> {
    type Options = NoOptions;

    fn resolve(selection: BuildSelection, _: NoOptions) -> Result<ResolvedPlan, PlanError> {
        selection.reject_debug()?;
        let payload = selection.payload.unwrap_or_else(|| "uefi".into());
        let mut features = vec!["bundle-bl33".into()];
        match payload.as_str() {
            "halt" => {}
            "uefi" => features.push("payload-uefi".into()),
            _ => {
                return Err(PlanError::unsupported_payload(
                    "the Altra BL33 supports the halt and UEFI payloads",
                ));
            }
        }
        let window = Span {
            base: BL33.base,
            size: BL33.size,
        };
        let tfa = Span {
            base: SECURE_DRAM_BASE,
            size: HOB.base + HOB.size - SECURE_DRAM_BASE,
        };
        let descriptor = EncodedLayout::encode(
            0,
            &[
                window.region(RegionKind::Image),
                window.region(RegionKind::Writable),
                tfa.region(RegionKind::Reserved),
            ],
        )
        .map_err(|e| e.to_string())?;
        let link = resolved_ram_stage(&RamStage {
            board: B::NAME,
            platform: Platform::Aarch64,
            boot_hart_id: 0,
            window,
            stack_size: STACK_SIZE,
            heap_size: HEAP_SIZE,
            egon_head: false,
            descriptor: &descriptor,
        })?;
        let plan = ResolvedPlan {
            payload,
            platform: Platform::Aarch64,
            units: vec![
                StageUnit {
                    name: UNIT.into(),
                    platform: Platform::Aarch64,
                    features,
                    codegen: &[],
                    linker_script: link.linker_script,
                    output: UnitOutput::Executable {
                        expectations: link.expectations,
                        load_address: window.base,
                        flat_capacity: window.size,
                    },
                }
                .into(),
            ],
            stages: vec![UNIT.into()],
            images: vec![ImageStep::new(
                "flash",
                ImageOperation::AmpereFlash(AmpereFlash {
                    stage_unit: UNIT.into(),
                }),
            )],
            inputs: vec![InputFile {
                name: AmpereFlash::FLASH.into(),
                default: None,
                capacity: AmpereFlash::CAPACITY,
            }],
            run: None,
            options: Default::default(),
        };
        plan.validate()?;
        Ok(plan)
    }
}

impl<B: Ac01Board> HostAcpi<B> for Plan<B> {
    fn acpi_baselines(base: u64) -> Result<AcpiOutcome, String> {
        let handoff = hob::example();
        let topology =
            Topology::from_handoff(&handoff, 0).map_err(|e| std::format!("topology: {e:?}"))?;
        let complexes = RootComplex::all(B::PCI_SEGMENTS);
        let roots = complexes
            .into_iter()
            .map(RootComplex::root)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| std::format!("root bridges: {e:?}"))?;
        let roots: Vec<_> = complexes.into_iter().zip(&roots).collect();
        let bytes = acpi::tables::<B>(base, &topology, &handoff, &roots)
            .map_err(|e| std::format!("tables: {e:?}"))?;
        Ok(AcpiOutcome::Images {
            images: vec![AcpiBaseline {
                scenario: "baseline".into(),
                physical_base: base,
                rsdp: base,
                bytes,
                // The model describes a single root bridge.
                resources: None,
            }],
        })
    }
}
