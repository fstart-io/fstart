// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2020 - 2024, Ampere Computing LLC. All rights reserved.

//! The ACPI tables, from edk2-platforms AmpereAltraPkg `AcpiCommonTables` and
//! ADLINK's `ComHpcAltPkg/Ac01AcpiTables`: the processors, interrupts and
//! timers of the SoC, the console and the PCIe root complexes in use.

use super::{
    Ac01Board,
    hob::Handoff,
    memory::{WATCHDOG_CONTROL_BASE, WATCHDOG_REFRESH_BASE},
    pcie::{ROOT_COUNT, RootComplex},
    topology::Topology,
};
use alloc::vec::Vec;
use fstart_acpi::{
    Aml, AmlError, acpi_dsl,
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
const GICC_PMU_GSIV: u32 = 23;
const GICC_MAINTENANCE_GSIV: u32 = 25;
const GICC_SPE_OVERFLOW_GSIV: u16 = 21;
const TIMER_SECURE_EL1_GSIV: u32 = 29;
const TIMER_NONSECURE_EL1_GSIV: u32 = 30;
const TIMER_VIRTUAL_GSIV: u32 = 27;
const TIMER_NONSECURE_EL2_GSIV: u32 = 26;
const WATCHDOG_GSIV: u32 = 92;
const UART0_GSIV: u32 = 98;
/// The GPIO block whose line 7 is low while the shutdown button is pressed,
/// and that line's interrupt.
const GPI_BASE: u64 = 0x1000_027b_0000;
const SHUTDOWN_GSIV: u32 = 327;
const UART_MMIO_SIZE: u64 = 0x1000;
/// INTA of the first root complex; each has four.
const INTX_GSIV: u32 = 128;
const INTX_PINS: u32 = 4;
const PRT_ALL_FUNCTIONS: u32 = 0xffff;
/// The device IDs an ITS sees from a root complex: one per requester ID.
const DEVICE_IDS: u32 = 1 << 16;

/// All tables, to be placed at `address`, for the root complexes `roots`.
pub fn tables<B: Ac01Board>(
    address: u64,
    topology: &Topology,
    handoff: &Handoff,
    roots: &[(RootComplex, &PciRoot)],
) -> Result<Vec<u8>, AmlError> {
    let console = B::CONSOLE;
    let mut dsdt = uart(console.base_addr)?;
    dsdt.extend(power_button());
    let mut affinity = Vec::new();
    for (index, cpu) in (0u16..).zip(topology.cpus()) {
        let domain = u32::from(cpu.node);
        let proximity = serialize(&Name::new("_PXM".into(), &domain));
        let name = ProcessorName::new(index);
        dsdt.extend(processor_device(name, cpu.acpi_uid, &proximity)?);
        affinity.push(SratEntry::Gicc {
            domain,
            acpi_uid: cpu.acpi_uid,
        });
    }
    affinity.extend(handoff.usable_dram().map(|bank| SratEntry::Memory {
        domain: bank.node,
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
                .performance_interrupt(GICC_PMU_GSIV, Trigger::Level)
                .maintenance_interrupt(GICC_MAINTENANCE_GSIV, Trigger::Level)
                .overflow_interrupt(GICC_SPE_OVERFLOW_GSIV),
        );
    }
    madt.add_structure(Gicd::new(0, GICD_BASE, GicVersion::GICv3));
    madt.add_structure(Gicr::new(GICR_BASE, GICR_SIZE));
    // The vendor lists every one, also of root complexes that are off.
    for id in (0u32..).take(ROOT_COUNT) {
        madt.add_structure(GicIts::new(id, ITS_BASE + u64::from(id) * ITS_STRIDE));
    }
    madt
}

fn gtdt() -> fstart_acpi::sdt::Sdt {
    build_gtdt(&GtdtConfig {
        cnt_ctrl_base: u64::MAX,
        secure_el1_gsiv: TIMER_SECURE_EL1_GSIV,
        nonsecure_el1_gsiv: TIMER_NONSECURE_EL1_GSIV,
        virtual_gsiv: TIMER_VIRTUAL_GSIV,
        nonsecure_el2_gsiv: TIMER_NONSECURE_EL2_GSIV,
        timer_flags: 0,
        watchdogs: &[Watchdog {
            refresh_base: WATCHDOG_REFRESH_BASE,
            control_base: WATCHDOG_CONTROL_BASE,
            gsiv: WATCHDOG_GSIV,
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
            let index = u32::from(complex.index());
            MsiSmmuV3Root {
                pci_segment: root.info().segment,
                smmu_base: complex.csr().base,
                proximity_domain: 0,
                its_id: index,
                device_id_base: index * DEVICE_IDS,
                smmu_msi_id: index * DEVICE_IDS,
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
        base + UART_MMIO_SIZE - 1,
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

/// The power button, and the event device that tells the OS of a press.
fn power_button() -> Vec<u8> {
    acpi_dsl! {
        Device("PWRB") {
            Name("_HID", EisaId("PNP0C0C"));
            Name("_UID", 0u32);
        }
        Device("GED0") {
            Name("_HID", "ACPI0013");
            Name("_UID", 0u32);
            Name("_CRS", ResourceTemplate {
                Interrupt(ResourceConsumer, Level, ActiveHigh, Exclusive, #{const dword SHUTDOWN_GSIV});
            });
            OperationRegion("GPI_", SystemMemory, #{const qword GPI_BASE}, 0x48u32);
            Field("GPI_", DWordAcc, NoLock, Preserve) {
                // Direction: 0 is an input.
                Offset(0x04), , 7, DIR7, 1,
                Offset(0x30), , 7, IEN7, 1,
                // Interrupt type and polarity: 0 is level and low.
                Offset(0x34), , 7, TYP7, 1,
                Offset(0x38), , 7, POL7, 1,
                Offset(0x3C), , 7, STS7, 1,
                Offset(0x40), , 7, CLR7, 1,
                Offset(0x44), , 7, MSK7, 1,
            }
            Method("_INI", 0, NotSerialized) {
                TYP7 = 0u32;
                POL7 = 0u32;
                DIR7 = 0u32;
                IEN7 = 1u32;
                MSK7 = 0u32;
            }
            Method("_EVT", 1, Serialized) {
                If (STS7) {
                    CLR7 = 1u32;
                    Notify(PWRB, 0x80u32);
                }
            }
        }
    }
    .into()
}

fn root_bridge(complex: RootComplex, root: &PciRoot) -> Result<Vec<u8>, AmlError> {
    const BRIDGES: [&str; 8] = [
        "PCI0", "PCI1", "PCI2", "PCI3", "PCI4", "PCI5", "PCI6", "PCI7",
    ];
    const REGISTERS: [&str; 8] = [
        "RES0", "RES1", "RES2", "RES3", "RES4", "RES5", "RES6", "RES7",
    ];
    let index = usize::from(complex.index());
    let uid = u32::from(complex.index());
    let info = root.info();
    let mut body = serialize(&Name::new("_HID".into(), &"PNP0A08"));
    Name::new("_CID".into(), &"PNP0A03").to_aml_bytes(&mut body);
    for (name, value) in [
        ("_SEG", u32::from(info.segment)),
        ("_BBN", info.bus_start.into()),
        ("_UID", uid),
        ("_CCA", 1),
    ] {
        Name::new(name.into(), &value).to_aml_bytes(&mut body);
    }
    body.extend(pci_root::crs(root));
    body.extend(pci_host_osc(
        PciControl::AER::SET + PciControl::CAPABILITY::SET,
    ));
    let mut routing = PackageBuilder::new();
    for device in 1..=u32::from(complex.kind().ports()) {
        for pin in 0..INTX_PINS {
            let mut entry = PackageBuilder::new();
            for field in [
                device << 16 | PRT_ALL_FUNCTIONS,
                pin,
                0,
                INTX_GSIV + INTX_PINS * uid + pin,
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
