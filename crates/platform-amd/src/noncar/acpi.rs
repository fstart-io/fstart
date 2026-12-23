// SPDX-License-Identifier: MIT OR Apache-2.0
//! The ACPI tables of the die SoCs: what the dies and the enumeration
//! report, built by [`crate::acpi`] into reserved firmware memory.

use crate::acpi::{Cpu, Ioapic, Iommu, RootBridgeAcpi};
use fstart_driver_amd::{
    ccx::Thread,
    nbio::{ioapic::IOAPIC_FEATURES_ENABLE, iommu},
};
use fstart_pci::PciRoot;

/// The ID [`crate::soc::Hw::init_ioapics`] gives the FCH
/// IOAPIC; the NBIO IOAPIC of die n has 1 + n.
pub const FCH_IOAPIC_ID: u8 = 0;

/// The root bridge of die `die`, `root` as the allocator enumerated it,
/// with its NBIO IOAPIC at `ioapic_base` and its IOMMU. With `numa` the
/// die is a proximity domain.
pub fn root_bridge(
    die: u8,
    root: &PciRoot,
    ioapic_base: u32,
    iommu: Option<iommu::Iommu>,
    numa: bool,
) -> RootBridgeAcpi<'_> {
    RootBridgeAcpi {
        root,
        fch: die == 0,
        domain: numa.then_some(die.into()),
        ioapic: Some(Ioapic {
            id: 1 + die,
            base: ioapic_base.into(),
        }),
        // Every die reaches its own NBIO's registers.
        ioapic_features: IOAPIC_FEATURES_ENABLE.address(),
        routes: None,
        iommu: iommu.map(Iommu::from),
        iommu_host: None,
    }
}

/// The threads `apic_ids` in MADT order: the first thread of every core in
/// APIC ID order, then the second threads (thread 1 of a Zen core is APIC
/// ID bit 0). With `numa` their die (APIC ID \[5:4\]) is their domain.
pub fn cpus(apic_ids: &[u32], numa: bool) -> alloc::vec::Vec<Cpu> {
    let mut ids = apic_ids.to_vec();
    ids.sort_unstable_by_key(|&id| (id & 1, id));
    ids.into_iter()
        .map(|apic_id| Cpu {
            apic_id,
            domain: if numa {
                Thread::die_of(apic_id).into()
            } else {
                0
            },
            aml: alloc::vec::Vec::new(),
        })
        .collect()
}

/// Build the tables for the dies with the root bridges `roots` the
/// allocator enumerated, their NBIO IOAPICs at `ioapics` (by die) and what
/// the silicon init left; returns the RSDP.
#[cfg(all(feature = "bundle", target_os = "none"))]
pub fn install<S: super::DieSoc>(
    ctx: &super::Ctx<'_, S>,
    roots: &[PciRoot],
    ioapics: &[u32],
    silicon: &super::Silicon<S>,
    board: &crate::acpi::Board,
) -> Option<u64> {
    use super::MAX_DIES;
    use crate::acpi::{self, Domain};
    use fstart_driver_amd::{ccx::power, df::Die};
    use fstart_pci::ecam::GlobalEcam;
    use heapless::Vec;

    // Room for a full 128-KiB ROM in both _ROM and VFCT plus platform tables.
    const TABLE_CAPACITY: usize = 0x8_0000;
    #[repr(C, align(4096))]
    struct Tables([u8; TABLE_CAPACITY]);
    static mut TABLES: Tables = Tables([0; TABLE_CAPACITY]);

    let dies: &[Die<S, GlobalEcam>] = &ctx.hw.dies;
    // The dies are the domains if they are NUMA nodes.
    let memory = S::die_memory(dies);
    let root_bridges: Vec<RootBridgeAcpi<'_>, MAX_DIES> = dies
        .iter()
        .zip(roots)
        .map(|(die, root)| {
            let index = die.index();
            // SAFETY: the IOMMU MMIO is in the identity-mapped pool.
            let iommu = unsafe { S::iommu(&silicon.state, die) };
            let bridge = root_bridge(
                index,
                root,
                ioapics[usize::from(index)],
                iommu,
                memory.is_some(),
            );
            RootBridgeAcpi {
                ioapic_features: bridge.ioapic_features + S::NBIO_OFFSET,
                ..bridge
            }
        })
        .collect();
    let mut cpus = cpus(&silicon.cpus.apic_ids, memory.is_some());
    // `_CPC` for every CPU with the PCCT, or neither.
    let channels = S::cppc(&silicon.state);
    let performance: Result<alloc::vec::Vec<_>, _> = cpus
        .iter()
        .map(|cpu| crate::iod::cppc::cpc(channels, cpu.apic_id))
        .collect();
    let pcct = match performance {
        Ok(aml) => {
            for (cpu, aml) in cpus.iter_mut().zip(aml) {
                cpu.aml = aml;
            }
            crate::iod::cppc::pcct(channels)
        }
        Err(_) => {
            fstart_log::error!("ACPI: the PCC channels don't fit the CPUs, no CPPC");
            None
        }
    };
    let tables: alloc::vec::Vec<_> = silicon.tables.iter().cloned().chain(pcct).collect();
    // One socket.
    let domains: Vec<Domain, MAX_DIES> = dies.iter().map(|_| Domain { socket: 0 }).collect();
    // SAFETY: the BSP, reading the architectural C-state MSRs; every core
    // runs the BSP's setup.
    let msr = unsafe { fstart_arch::x86::cpu::msr::NativeMsr::new() };
    // SAFETY: firmware BSS in the reserved early region, written once.
    let storage = unsafe { &mut (*core::ptr::addr_of_mut!(TABLES)).0 };
    acpi::install(
        &acpi::Soc {
            soc: S::ACPI,
            pci: S::pci_segment(ctx.hw),
            cpus: &cpus,
            fch_ioapic_id: FCH_IOAPIC_ID,
            root_bridges: &root_bridges,
            numa: memory.as_ref().map(|memory| acpi::Numa {
                domains: &domains,
                memory,
                phys_addr_bits: fstart_arch::x86::physical_address_bits() as u8,
            }),
            cstates: power::cstate_info(&msr),
            threads_per_core: Thread::current().threads_per_core(),
            devices: &silicon.devices,
            ivrs_devices: &S::ivrs_devices(&silicon.state),
            sb_aml: &silicon.aml,
            sb_osc: None,
            tables: &tables,
            // Zeppelin's and Picasso's firmware report none of the ABL's.
            abl: &[],
        },
        Some(&S::smi(ctx, &silicon.state)),
        ctx.board,
        board,
        storage,
    )
    .inspect_err(|_| fstart_log::error!("ACPI: tables don't fit"))
    .ok()
}
