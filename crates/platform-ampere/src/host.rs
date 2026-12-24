//! The build plan: one image, loaded by TF-A at a fixed address. Packing it
//! into a signed FIP and a flash image is not part of the build.

extern crate std;

use crate::ac01::{Ac01Board, BL33, HOB, memory::SECURE_DRAM_BASE};
use fstart_core::Platform;
use fstart_core::layout::RegionKind;
use fstart_image_build::{
    acpi::{AcpiOutcome, HostAcpi},
    build_plan::{StageUnit, UnitOutput},
    layout::EncodedLayout,
    linker::{RamStage, resolved_ram_stage},
    plan::{BuildSelection, HostPlan, NoOptions, PlanError, ResolvedPlan, Span},
};
use std::{
    string::{String, ToString},
    vec,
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
        let payload = selection.payload.unwrap_or_else(|| "halt".into());
        if payload != "halt" {
            return Err(PlanError::unsupported_payload(
                "the Altra BL33 boots no payload yet",
            ));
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
                    features: vec!["bundle-bl33".into()],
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
            images: vec![],
            inputs: vec![],
            run: None,
            options: Default::default(),
        };
        plan.validate()?;
        Ok(plan)
    }
}

impl<B: Ac01Board> HostAcpi<B> for Plan<B> {
    fn acpi_baselines(_base: u64) -> Result<AcpiOutcome, String> {
        Ok(AcpiOutcome::NotApplicable {
            reason: "the tables describe the machine TF-A reports at boot".into(),
        })
    }
}
