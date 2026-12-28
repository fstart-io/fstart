//! Hand the machine to CrabEFI.

use super::{
    Ac01Board, BL33, acpi, flash,
    hob::Handoff,
    memory::{ACPI, SOC},
    mm::Mm,
    pcie::{Pcie, RootComplex, smmu},
    topology::Topology,
    watchdog,
};
use alloc::vec::Vec;
use fstart_boot::crabefi::{
    COHERENT_IDENTITY_DMA, EcamReadWidth, MemoryType, PciDmaDomain, PciEcamRegion, StorageBackend,
    UefiLaunchConfig, UefiServices, launch_aarch64_uefi, settings::FlashStorage,
};
use fstart_boot::machine::region;
use fstart_core::services::Console;
use fstart_core::services::memory_detect::{E820Entry, E820Kind};
use fstart_log::Hex;
use fstart_pci::PciRoot;
use fstart_stage::fail;

pub fn boot<B: Ac01Board>(
    handoff: &Handoff,
    topology: &Topology,
    pcie: Option<Pcie>,
    mm: Mm,
    console: &dyn Console,
) -> ! {
    let roots: Vec<(RootComplex, &PciRoot)> = pcie
        .iter()
        .flat_map(|pcie| pcie.roots.iter().copied().zip(pcie.ecam.roots()))
        .collect();
    let tables = match acpi::tables::<B>(ACPI.base, topology, handoff, &roots) {
        Ok(tables) if tables.len() as u64 <= ACPI.size => tables,
        Ok(_) => fail("room for the ACPI tables"),
        Err(_) => fail("ACPI tables"),
    };
    // SAFETY: `hob::parse` found RAM there, `map::add_ram` mapped it, and
    // nothing else uses it.
    unsafe {
        core::ptr::copy_nonoverlapping(tables.as_ptr(), ACPI.base as *mut u8, tables.len());
    }

    let ecam: Vec<_> = roots
        .iter()
        .map(|(_, root)| {
            let info = root.info();
            PciEcamRegion {
                base: info.ecam_base,
                segment: info.segment,
                bus_start: info.bus_start,
                bus_end: info.bus_end,
                read_width: EcamReadWidth::Dword,
            }
        })
        .collect();
    // CrabEFI drives nothing in a segment it gets no domain for.
    let pci_dma_domains = roots
        .iter()
        .filter(|(complex, _)| {
            let bypassed = smmu::is_bypassed(*complex);
            if !bypassed {
                fstart_log::warn!("ac01: PCIe RC{}: SMMU in use, no DMA", complex.index());
            }
            bypassed
        })
        .map(|(_, root)| PciDmaDomain {
            segment: root.info().segment,
            domain: COHERENT_IDENTITY_DMA,
        })
        .collect();
    let ram: Vec<_> = handoff
        .usable_dram()
        .map(|bank| E820Entry::new(bank.base, bank.size, E820Kind::Ram))
        .collect();
    let reserved: Vec<_> = [
        // The page tables stay in use until the OS installs its own.
        region(BL33, MemoryType::Reserved),
        region(ACPI, MemoryType::AcpiReclaimable),
        region(SOC, MemoryType::Mmio),
    ]
    .into_iter()
    .chain(
        roots
            .iter()
            .flat_map(|(complex, _)| complex.decoded())
            .map(|window| region(window, MemoryType::Mmio)),
    )
    .collect();
    let mut variables = variable_storage(mm);
    watchdog::stop();
    launch_aarch64_uefi(
        UefiLaunchConfig {
            services: UefiServices {
                pci_dma_domains,
                variable_storage: variables
                    .as_mut()
                    .map(|storage| storage as &mut dyn StorageBackend),
                ..Default::default()
            },
            acpi_s5: &[],
            acpi_devices: &[],
            console: Some(console),
            block_devices: &mut [],
            framebuffer: None,
            acpi_rsdp: Some(ACPI.base),
            acpi_log: None,
            smbios: None,
            fdt: None,
            ecam_regions: &ecam,
        },
        &ram,
        &reserved,
    )
}

/// Where CrabEFI keeps its variables. Without it they last until a reset.
fn variable_storage(mm: Mm) -> Option<FlashStorage<flash::VariableArea>> {
    let area = flash::VariableArea::find(mm)
        .inspect_err(|error| fstart_log::error!("ac01: no flash for UEFI variables: {:?}", *error))
        .ok()?;
    let size = area.size();
    fstart_log::info!(
        "ac01: UEFI variables in flash at {}, {} KiB",
        Hex(area.base()),
        size / 1024
    );
    Some(FlashStorage::new(area, size, flash::ERASE_SIZE, true))
}
