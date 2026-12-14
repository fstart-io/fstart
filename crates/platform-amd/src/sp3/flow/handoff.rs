//! The ACPI tables of the flow, from what the silicon steps left
//! (INTEGRATION_NOTES §10).

extern crate alloc;

use alloc::vec::Vec;

use super::{Ctx, OrHalt};

/// Build and place the ACPI tables (ACPI_SMM, `crate::acpi` with what SP3
/// adds, `crate::sp3::acpi`); returns the RSDP address. The tables live in
/// the stage heap, inside the reserved early region.
pub(crate) fn acpi(
    ctx: &Ctx<'_>,
    numa_plan: Option<crate::sp3::silicon::steps::NumaPlan>,
    nbios: &[fstart_driver_amd::nbio::Nbio<crate::sp3::silicon::hw::Pci>],
    pci: &fstart_pci::PciEcam,
    board: &crate::acpi::Board,
    facts: &crate::board::Facts,
) -> u64 {
    use crate::acpi::{self, Cpu, Ioapic, Iommu, RootBridgeAcpi};
    use crate::sp3::acpi::{FchAcpi, einj};
    use fstart_driver_amd::ccx::pm as power;
    use fstart_driver_amd::nbio::ioapic::IOAPIC_FEATURES_ENABLE;
    use fstart_driver_amd::nbio::ioapic::fch_ioapic_id;

    // Naples has no CPPC through the SMU.
    let cppc: Vec<_> = ctx
        .soc
        .cppc
        .iter()
        .map(|c| crate::sp3::acpi::cppc::Channel {
            info: c.info,
            base: c.base,
            smu_bar: c.smu_bar,
            lowest_mhz: c.lowest_mhz,
            nominal_mhz: c.nominal_mhz,
            slots: &c.slots,
        })
        .collect();
    let cpus: Vec<Cpu> = ctx
        .soc
        .apic_ids
        .iter()
        .enumerate()
        .map(|(i, &apic_id)| Cpu {
            apic_id,
            domain: numa_plan
                .as_ref()
                .and_then(|n| n.cpus.get(i).copied())
                .unwrap_or(0),
            aml: crate::sp3::acpi::cppc::cpc(&cppc, apic_id).or_halt("ACPI tables"),
        })
        .collect();
    let root_bridges: Vec<RootBridgeAcpi<'_>> = ctx
        .soc
        .topology
        .root_bridges
        .iter()
        // The root bridges the allocator was built from.
        .zip(pci.roots())
        .zip(nbios)
        .enumerate()
        .map(|(i, ((bridge, root), n))| RootBridgeAcpi {
            root,
            fch: bridge.primary,
            domain: numa_plan
                .as_ref()
                .and_then(|p| p.root_bridges.get(i).copied()),
            ioapic: n.ioapic_info().map(|ioapic| Ioapic {
                id: ioapic.id,
                base: ioapic.base,
            }),
            ioapic_features: n.at(IOAPIC_FEATURES_ENABLE.address()),
            routes: None,
            iommu: n.iommu_info().map(|info| Iommu {
                also: None,
                base: info.base,
                registers: iommu_registers(&info),
            }),
            iommu_host: None,
            bridges: None,
            cxl: None,
        })
        .collect();
    let threads_per_core =
        1 + crate::sp3::silicon::cpu::this_thread(ctx.soc.generation).smt() as u8;
    let (domains, memory): (Vec<acpi::Domain>, Vec<acpi::MemoryAffinity>) = numa_plan
        .as_ref()
        .map(|p| {
            (
                p.domains
                    .iter()
                    .map(|&socket| acpi::Domain::cpu(socket))
                    .collect(),
                p.memory
                    .iter()
                    .map(|&(base, end, domain)| acpi::MemoryAffinity { base, end, domain })
                    .collect(),
            )
        })
        .unwrap_or_default();
    if let Some(p) = &numa_plan {
        fstart_log::info!(
            "acpi: {} NUMA domains, {} memory ranges",
            p.domains.len() as u32,
            p.memory.len() as u32
        );
    }
    // The FCH's UARTs, I2C controllers and GPIO as the FCH tasks left them,
    // and those of them the generation's IVRS lists.
    let (fch_aml, ivrs_devices) = {
        use fstart_driver_amd::fch::FchHw;
        let fch = FchAcpi::read(ctx.soc.fch.mmio(), ctx.soc.fch.io());
        let generation = crate::sp3::silicon::Generation::of(ctx.soc.generation);
        (
            fch.sb_aml().or_halt("ACPI tables"),
            crate::sp3::acpi::ivrs_devices(generation, &fch),
        )
    };
    // The initialization SMI enabled the PSP backend and checked the live
    // Rome/ECC map. Only the boot flow reads this flag; SMM authorization
    // lives in SMRAM, not in this shared page.
    let einj_supported = ctx.smm.is_some() && {
        // SAFETY: the fixed communication page in reserved early RAM.
        unsafe {
            fstart_core::mmio::read64(
                (crate::sp3::einj::BASE + crate::sp3::einj::SUPPORTED) as *const u64,
            ) == 8
        }
    };
    // EINJ, then the PCCT of the SMU-served CPPC.
    let pcct = crate::sp3::acpi::cppc::pcct(&cppc);
    let tables: Vec<Vec<u8>> = einj_supported
        .then(einj::table)
        .into_iter()
        .chain(pcct)
        .collect();
    if einj_supported {
        let targets = ctx.smm.map(|s| s.soc.einj.targets).unwrap_or([0; 2]);
        let first = targets
            .iter()
            .copied()
            .find(|&t| t != 0)
            .unwrap_or(crate::sp3::einj::SCRATCH);
        let trigger = einj::trigger(first);
        // SAFETY: the fixed communication page is in reserved early RAM,
        // disjoint from the heap and scratch page; no concurrent OS yet.
        unsafe {
            core::ptr::copy_nonoverlapping(
                trigger.as_ptr(),
                (crate::sp3::einj::BASE + crate::sp3::einj::TRIGGER) as *mut u8,
                trigger.len(),
            );
        }
        for (socket, &address) in targets.iter().enumerate().filter(|(_, t)| **t != 0) {
            fstart_log::info!(
                "einj: socket {} correctable scratch {:#x}",
                socket as u32,
                address
            );
        }
    }
    // The ABL's errors as the SSP and GN vendors read them; Naples's
    // firmware reads none.
    let abl = match crate::sp3::silicon::Generation::of(ctx.soc.generation) {
        crate::sp3::silicon::Generation::Naples => Vec::new(),
        _ => acpi::apei::abl_errors(&ctx.soc.apob, fstart_driver_amd::apob::event::DimmBits::SSP),
    };
    const ACPI_SIZE: usize = 0x4_0000;
    let storage = crate::memory::dma_alloc(ACPI_SIZE, 0x1000).or_halt("DMA allocation");
    acpi::install(
        &acpi::Soc {
            soc: crate::sp3::acpi::of(crate::sp3::silicon::Generation::of(ctx.soc.generation)),
            pci: ctx.soc.pci_root,
            cpus: &cpus,
            fch_ioapic_id: fch_ioapic_id(ctx.soc.generation),
            root_bridges: &root_bridges,
            numa: numa_plan.as_ref().map(|_| acpi::Numa {
                domains: &domains,
                memory: &memory,
                phys_addr_bits: ctx.soc.phys_addr_bits,
            }),
            cstates: power::cstate_info(&ctx.soc.policy.ccx.cstates),
            threads_per_core,
            devices: &[],
            ivrs_devices: &ivrs_devices,
            sb_aml: &fch_aml,
            claimed_mmio: &[],
            tables: &tables,
            abl: &abl,
            platform_errors: &[],
            firmware_first: None,
        },
        ctx.smm.as_ref().map(|smm| &smm.fch),
        facts,
        board,
        storage,
    )
    .or_halt("ACPI tables")
}

/// The IOMMU capability and MMIO registers IVRS copies (ACPI_SMM §3.6).
fn iommu_registers(
    info: &fstart_driver_amd::nbio::iommu::IommuInfo,
) -> fstart_acpi::ivrs::IommuRegisters {
    use fstart_pci::{ConfigRegionAccess, PciAddress};
    let pci = crate::sp3::silicon::hw::Pci::default();
    let function = PciAddress::new(0, info.bus, info.devfn >> 3, info.devfn & 7);
    let cap = u16::from(info.cap_offset);
    // SAFETY: the IOMMU function and its enabled MMIO block, read only.
    let cfg = |off: u16| unsafe { pci.read(function, cap + off) };
    let mmio = |off: u64| unsafe {
        let p = (info.base + off) as *const u32;
        u64::from(fstart_core::mmio::read32(p))
            | u64::from(fstart_core::mmio::read32(p.add(1))) << 32
    };
    fstart_acpi::ivrs::IommuRegisters {
        capability: cfg(0),
        range: cfg(0xc),
        misc: cfg(0x10),
        control: mmio(0x18),
        efr: mmio(0x30),
        efr2: mmio(0x1a0),
        counter_config: mmio(0x4000),
    }
}
