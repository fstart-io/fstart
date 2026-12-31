pub mod acpi;
pub mod amd;
pub mod ampere;
pub mod assemble;
pub mod boot_test;
pub mod build_plan;
pub mod bundle;
pub mod capsule;
pub mod files;
pub mod fsp;

mod coreboot_payload;
pub mod deployment;
pub mod donor;
pub mod elf;
mod elf_flat;
mod elf_payload;
pub mod image;
pub mod image_steps;
pub mod inspect;
mod intel_assembly;
pub mod intel_fit;
pub mod intel_flash;
pub mod intel_plan;
pub mod layout;
pub mod linker;
pub mod options;
mod patch;
pub mod plan;
pub mod run;
pub mod secure_boot;
pub mod slots;
pub mod smm_image;
pub mod stack_audit;
mod summary;
pub mod synthetic;
mod tfa;
pub mod x86_flash;
pub mod x86_payload;
pub mod xip_flash;

use std::path::PathBuf;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StageBinary {
    pub name: String,
    pub path: PathBuf,
    pub run_path: PathBuf,
    pub load_addr: u64,
}
