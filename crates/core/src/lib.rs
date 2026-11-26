//! Core no_std types, MMIO/PIO primitives, and service traits for fstart.
//!
//! These types define the Rust board configuration schema, firmware filesystem
//! structures, and security primitives.
//!
//! `no_std` by default — uses `heapless` collections for bounded containers.

#![cfg_attr(not(feature = "std"), no_std)]

#[cfg(feature = "alloc")]
extern crate alloc;

pub mod acpi;
#[cfg(feature = "host")]
pub mod board;
#[cfg(feature = "host")]
pub mod builder;
pub mod checksum;
pub mod const_vec;
pub mod description;
pub mod ffs;
pub mod handoff;
pub mod indexed;
pub mod intel_microcode;
pub mod layout;
pub mod memory;
pub mod memory_info;
pub mod meta;
pub mod platform;
pub mod prolog;
pub mod security;
pub mod smbios;
pub mod smm;
pub mod stage;
pub mod task;
pub mod typed;

pub mod mmio;
pub mod payload_manifest;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub mod pio;
pub mod services;

pub use acpi::{
    AcpiAhciDevice, AcpiConfig, AcpiGenericDevice, AcpiInterruptFlags, AcpiPcieRootDevice,
    AcpiPlatform, AcpiResource, AcpiWatchdog, AcpiXhciDevice, ArmPlatformAcpi,
};
#[cfg(feature = "host")]
pub use board::{
    BoardBuildPolicy, BoardConfig, FdtSource, FirmwareConfig, FirmwareImagePolicy, FitParseMode,
    FitPayload, LinuxPayload, PayloadConfig, PayloadKind, X86LinuxBoot,
};
#[cfg(feature = "host")]
pub use builder::{
    default_security_config, elf_payload, x86_coreboot_payload, x86_linux_payload, x86_uefi_payload,
};
pub use const_vec::ConstVec;
pub use ffs::{
    Compression, DigestSet, FileType, LOCATOR_MAGIC, LOCATOR_SIZE, LOCATOR_VERSION, LocatorBlock,
    LocatorRef, SIGNATURE_SIZE, Segment, SegmentFlags, SegmentKind, Signature, SignatureKind,
    VerificationKey,
};
#[cfg(feature = "alloc")]
pub use ffs::{EntryContent, ImageManifest, Region, RegionContent, RegionEntry};
pub use memory::{
    CarConfig, FlashLayout, IntelIfdFlashLayout, IntelIfdRegion, IntelIfdRegionConfig, MemoryMap,
    MemoryMapError, MemoryRegion, RegionKind, X86LegacyFlashLayout,
};
pub use meta::{hstr, hvec};
pub use platform::{FirmwareKind, Platform};
pub use security::{DigestAlgorithm, SecurityConfig, SignatureAlgorithm};
pub use smbios::SmbiosConfig;
pub use smm::{CorebootSmmCompat, SmmConfig};
#[cfg(feature = "host")]
pub use stage::{
    FirmwareImageConfig, MonolithicConfig, MpBuildConfig, RunsFrom, StageBuildConfig, StageConfig,
    StageLayout, effective_stage_load_addr,
};
pub use stage::{POSTCAR_STAGE_NAME, TempRamBuffer};
pub use typed::{Io8, Io16, IoAddr, Irq, Mmio8, Mmio16, Mmio32, Mmio64, MmioAddr, io16, mmio32};
