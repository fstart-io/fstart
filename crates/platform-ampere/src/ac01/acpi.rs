// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2020 - 2024, Ampere Computing LLC. All rights reserved.

//! The ACPI tables, from edk2-platforms AmpereAltraPkg `AcpiCommonTables` and
//! ADLINK's `ComHpcAltPkg/Ac01AcpiTables`: the processors, interrupts and
//! timers of the SoC, the console and the PCIe root complexes in use.

use super::{Ac01Board, hob::Handoff, pcie::RootComplex, topology::Topology};
use alloc::vec::Vec;
use fstart_acpi::{
    Aml, AmlError,
    aml::{AddressSpace, AddressSpaceCacheable, Interrupt, Name, PackageBuilder, ResourceTemplate},
    aml_linker::device_vec,
    fadt::PmProfile,
    gtdt::{GtdtConfig, Watchdog, build_gtdt},
    iort::{MsiSmmuV3Root, build_iort_msi_smmuv3},
    madt::{
        EnabledStatus, GicIts, GicVersion, Gicc, Gicd, Gicr, LocalInterruptController, MADT,
        Trigger,
    },
    mcfg::MCFG,
    osc::{PciControl, pci_host_osc},
    pci_root,
    platform::{FadtConfig, assemble},
    processor::{ProcessorName, processor_device},
    serialize,
    spcr::build_spcr_pl011,
    srat::{SratEntry, build_srat},
};
use fstart_pci::PciRoot;

const GICD_BASE: u64 = 0x1001_0000_0000;
const GICR_BASE: u64 = 0x1001_0014_0000;
const GICR_SIZE: u32 = 0x100_0000;
/// One interrupt translation service per root complex.
const ITS_BASE: u64 = 0x1001_0004_0000;
const ITS_STRIDE: u64 = 0x2_0000;
const UART0_GSIV: u32 = 98;
/// INTA of the first root complex; each has four.
const INTX_GSIV: u32 = 128;

/// All tables, to be placed at `address`, for the root complexes `roots`.
pub fn tables<B: Ac01Board>(
    address: u64,
    topology: &Topology,
    handoff: &Handoff,
    roots: &[(RootComplex, &PciRoot)],
) -> Result<Vec<u8>, AmlError> {
    let console = B::CONSOLE;
    let mut dsdt = uart(console.base_addr)?;
    let mut affinity = Vec::new();
    for (index, cpu) in topology.cpus().enumerate() {
        let domain = u32::from(cpu.node);
        let proximity = serialize(&Name::new("_PXM".into(), &domain));
        let name = ProcessorName::new(index as u16);
        dsdt.extend(processor_device(name, cpu.acpi_uid, &proximity)?);
        affinity.push(SratEntry::Gicc {
            domain,
            acpi_uid: cpu.acpi_uid,
        });
    }
    affinity.extend(handoff.usable_dram().map(|bank| SratEntry::Memory {
        domain: bank.node as u32,
        base: bank.base,
        length: bank.size,
        hot_pluggable: false,
        non_volatile: false,
    }));
    for (complex, root) in roots {
        dsdt.extend(root_bridge(*complex, root)?);
    }
    let mut extra = alloc::vec![
        serialize(&build_spcr_pl011(
            console.base_addr,
            UART0_GSIV,
            console.clock_freq,
            console.baud_rate
        )),
        build_srat(&affinity),
    ];
    if !roots.is_empty() {
        extra.push(serialize(&mcfg(roots)));
        extra.push(serialize(&iort(roots)));
    }
    let fadt = FadtConfig {
        hw_reduced: true,
        arm_psci: true,
        pm_profile: PmProfile::PerformanceServer,
        ..FadtConfig::default()
    };
    let platform = [serialize(&madt(topology)), serialize(&gtdt())];
    Ok(assemble(address, &fadt, &platform, &dsdt, &extra))
}

fn madt(topology: &Topology) -> MADT {
    let mut madt = MADT::new(
        fstart_acpi::OEM_ID,
        fstart_acpi::OEM_TABLE_ID,
        fstart_acpi::OEM_REVISION,
        LocalInterruptController::Address(0),
    );
    for cpu in topology.cpus() {
        madt.add_structure(
            Gicc::new(EnabledStatus::Enabled)
                .acpi_processor_uid(cpu.acpi_uid)
                .mpidr(cpu.mpidr)
                .performance_interrupt(23, Trigger::Level)
                .maintenance_interrupt(25, Trigger::Level)
                .overflow_interrupt(21),
        );
    }
    madt.add_structure(Gicd::new(0, GICD_BASE, GicVersion::GICv3));
    madt.add_structure(Gicr::new(GICR_BASE, GICR_SIZE));
    // The vendor lists every one, also of root complexes that are off.
    for id in 0..super::pcie::ROOT_COUNT as u32 {
        madt.add_structure(GicIts::new(id, ITS_BASE + u64::from(id) * ITS_STRIDE));
    }
    madt
}

fn gtdt() -> fstart_acpi::sdt::Sdt {
    build_gtdt(&GtdtConfig {
        cnt_ctrl_base: u64::MAX,
        secure_el1_gsiv: 29,
        nonsecure_el1_gsiv: 30,
        virtual_gsiv: 27,
        nonsecure_el2_gsiv: 26,
        timer_flags: 0,
        watchdogs: &[Watchdog {
            refresh_base: 0x1000_027d_0000,
            control_base: 0x1000_027c_0000,
            gsiv: 92,
            timer_flags: 0,
        }],
    })
}

/// Linux reads the configuration space of this OEM's table in dwords.
fn mcfg(roots: &[(RootComplex, &PciRoot)]) -> MCFG {
    let mut mcfg = MCFG::new(*b"Ampere", *b"Altra   ", 1);
    for (_, root) in roots {
        let info = root.info();
        mcfg.add_ecam(info.ecam_base, info.segment, info.bus_start, info.bus_end);
    }
    mcfg
}

/// Each root complex reaches memory through an SMMU of its own, the first of
/// its registers, and its interrupts go to an ITS of its own.
fn iort(roots: &[(RootComplex, &PciRoot)]) -> fstart_acpi::sdt::Sdt {
    let routes: Vec<_> = roots
        .iter()
        .map(|(complex, root)| {
            let index = complex.index() as u32;
            MsiSmmuV3Root {
                pci_segment: root.info().segment,
                smmu_base: complex.csr().base,
                proximity_domain: 0,
                its_id: index,
                device_id_base: index << 16,
                smmu_msi_id: index << 16,
                memory_address_limit: 64,
                ats: true,
            }
        })
        .collect();
    build_iort_msi_smmuv3(&routes)
}

fn uart(base: u64) -> Result<Vec<u8>, AmlError> {
    let registers = AddressSpace::<u64>::new_memory(
        AddressSpaceCacheable::NotCacheable,
        true,
        base,
        base + 0xfff,
        None,
    );
    let interrupt = Interrupt::new(true, false, false, false, UART0_GSIV);
    let mut body = serialize(&Name::new("_HID".into(), &"ARMH0011"));
    Name::new("_UID".into(), &0u8).to_aml_bytes(&mut body);
    Name::new("_CCA".into(), &1u8).to_aml_bytes(&mut body);
    let resources = ResourceTemplate::new(alloc::vec![&registers, &interrupt]);
    Name::new("_CRS".into(), &resources).to_aml_bytes(&mut body);
    device_vec("URT0", &body)
}

fn root_bridge(complex: RootComplex, root: &PciRoot) -> Result<Vec<u8>, AmlError> {
    const BRIDGES: [&str; 8] = [
        "PCI0", "PCI1", "PCI2", "PCI3", "PCI4", "PCI5", "PCI6", "PCI7",
    ];
    const REGISTERS: [&str; 8] = [
        "RES0", "RES1", "RES2", "RES3", "RES4", "RES5", "RES6", "RES7",
    ];
    let index = complex.index();
    let info = root.info();
    let mut body = serialize(&Name::new("_HID".into(), &"PNP0A08"));
    Name::new("_CID".into(), &"PNP0A03").to_aml_bytes(&mut body);
    for (name, value) in [
        ("_SEG", u32::from(info.segment)),
        ("_BBN", info.bus_start.into()),
        ("_UID", index as u32),
        ("_CCA", 1),
    ] {
        Name::new(name.into(), &value).to_aml_bytes(&mut body);
    }
    body.extend(pci_root::crs(root));
    body.extend(pci_host_osc(
        PciControl::AER::SET + PciControl::CAPABILITY::SET,
    ));
    let mut routing = PackageBuilder::new();
    for port in 1..=4 * complex.lanes().len() as u32 {
        for pin in 0..4u32 {
            let mut entry = PackageBuilder::new();
            for field in [
                port << 16 | 0xffff,
                pin,
                0,
                INTX_GSIV + 4 * index as u32 + pin,
            ] {
                entry.add_element(&field);
            }
            routing.add_element(&entry);
        }
    }
    Name::new("_PRT".into(), &routing).to_aml_bytes(&mut body);
    let mut devices = device_vec(BRIDGES[index], &body)?;
    devices.extend(pci_root::motherboard(REGISTERS[index], root)?);
    Ok(devices)
}
