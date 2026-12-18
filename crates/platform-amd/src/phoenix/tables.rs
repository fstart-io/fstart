// SPDX-License-Identifier: MIT OR Apache-2.0
//! Phoenix's ACPI and SMBIOS tables, gathered for the shared builders
//! (`crate::acpi`, `crate::smbios`): one root bridge with the NBIO
//! IOAPIC (ID 1, GSI 24) and the IOMMU, the threads with their power
//! objects and, with the board's `native_cppc`, FFH `_CPC`, the FCH
//! controllers fstart left running, the PEP and the board's part.
extern crate alloc;

use super::{Phoenix, late::Late};
use crate::{
    acpi,
    flow::{Ctx, Silicon, Tables},
    soc::Init as _,
};
use alloc::vec::Vec;
use fstart_driver_amd::fch::{FchHw, aml::FchAcpi};
use fstart_pci::PciEcam;

/// FP7/FP7r2/FP8 are BGA packages with two DDR5/LPDDR5 channels.
const SMBIOS: crate::smbios::SocSmbios = crate::smbios::SocSmbios {
    socket_upgrade: 0x06,
    max_dimm_mib: 48 * 1024,
    channels_per_die: 2,
};

/// Room for the tables with a posted video ROM in both `_ROM` and VFCT.
const TABLE_CAPACITY: usize = 0x4_0000;

/// Build and install the tables: what `crate::flow::Soc::tables` does with
/// the [`Late`] the state keeps.
pub fn install(
    ctx: &Ctx<'_, Phoenix>,
    silicon: &Silicon<Phoenix>,
    late: &Late,
    pci: &PciEcam,
    identity: &acpi::SmbiosIdentity<'_>,
    board: acpi::Board,
) -> Tables {
    Tables {
        rsdp: acpi_tables(ctx, silicon, late, pci, &board)
            .inspect_err(|what| fstart_log::error!("phoenix: ACPI: {}", *what))
            .ok(),
        smbios: smbios(ctx, silicon, pci, identity),
        s5: fstart_core::description::AcpiSleepControl::new(
            ctx.config.fch.acpi.ports.control,
            acpi::S5_SLEEP_TYPE,
        ),
    }
}

fn acpi_tables(
    ctx: &Ctx<'_, Phoenix>,
    silicon: &Silicon<Phoenix>,
    late: &Late,
    pci: &PciEcam,
    board: &acpi::Board,
) -> Result<u64, &'static str> {
    #[repr(C, align(4096))]
    struct Storage([u8; TABLE_CAPACITY]);
    static mut STORAGE: Storage = Storage([0; TABLE_CAPACITY]);

    let root = pci.roots().first().ok_or("PCI root")?;
    // SAFETY: the IOMMU MMIO is in the identity-mapped pool.
    let iommu = unsafe {
        fstart_driver_amd::nbio::iommu::read_pci(
            &ctx.hw.dies[0].pci(),
            root.info().segment,
            *root.buses().start(),
        )
    };
    if iommu.is_none() {
        fstart_log::warn!("phoenix: no IOMMU, no IVRS");
    }
    let root_bridges = [acpi::RootBridgeAcpi {
        routes: Some(&late.routes),
        ..crate::noncar::acpi::root_bridge(0, root, late.nbio_ioapic, iommu, false)
    }];
    let mut cppc = acpi::cppc::aml(ctx.board.native_cppc, &silicon.cpus);
    let mut cpus: Vec<acpi::Cpu> = (silicon.cpus.apic_ids.iter())
        .map(|&apic_id| acpi::Cpu {
            apic_id,
            domain: 0,
            aml: cppc.next().unwrap_or_default(),
        })
        .collect();
    // The first thread of every core first, then the second ones.
    cpus.sort_unstable_by_key(|cpu| (cpu.apic_id & 1, cpu.apic_id));
    let fch = &ctx.hw.fch;
    let fch_acpi = FchAcpi::read(fch.mmio(), fch.io());
    let engines = late.mpio.ports.iter().map(|b| b.engine);
    let mut sb_aml = super::acpi::sb_aml(&fch_acpi, ctx.config, &late.routes, engines)
        .map_err(|_| "Phoenix devices")?;
    sb_aml.extend_from_slice(&silicon.aml);
    let mut tables = silicon.tables.clone();
    if let Some(uart) =
        fstart_driver_amd::fch::tacoma::UARTS.get(ctx.config.fch.console_uart as usize)
    {
        use fstart_acpi::Aml as _;
        let mut spcr = Vec::new();
        fstart_acpi::spcr::build_spcr_16550_mmio32(uart.base as u64, 48_000_000)
            .to_aml_bytes(&mut spcr);
        tables.push(spcr);
    }
    // SAFETY: the BSP, reading the architectural C-state MSRs.
    let msr = unsafe { fstart_arch::x86::cpu::msr::NativeMsr::new() };
    // SAFETY: firmware BSS in the reserved early region, written once.
    let storage = unsafe { &mut (*core::ptr::addr_of_mut!(STORAGE)).0 };
    acpi::install(
        &acpi::Soc {
            soc: &super::acpi::soc(ctx.config.fch.acpi.ports, &ctx.config.fch.usb),
            pci: Phoenix::pci_segment(ctx.hw),
            cpus: &cpus,
            fch_ioapic_id: crate::noncar::acpi::FCH_IOAPIC_ID,
            root_bridges: &root_bridges,
            numa: None,
            cstates: fstart_driver_amd::ccx::power::cstate_info(&msr),
            threads_per_core: fstart_driver_amd::ccx::Thread::current().threads_per_core(),
            devices: &silicon.devices,
            ivrs_devices: &fch_acpi.uart_requesters(),
            sb_aml: &sb_aml,
            tables: &tables,
            abl: &[],
        },
        Some(&super::fch::smi_config(ctx.config)),
        ctx.board,
        board,
        storage,
    )
    .map_err(|_| "tables don't fit")
}

/// One socket, the DRAM of the APOB's memory map, and the DDR5 DIMM
/// inventory from APOB `1/17` + `8/8`.
fn smbios(
    ctx: &Ctx<'_, Phoenix>,
    silicon: &Silicon<Phoenix>,
    pci: &PciEcam,
    identity: &acpi::SmbiosIdentity<'_>,
) -> Option<u64> {
    use fstart_driver_amd::apob::{phx as apob_phx, smbios::dram_ranges, sysmap};
    #[repr(C, align(4096))]
    struct Storage([u8; fstart_acpi::smbios::BUFFER_SIZE]);
    static mut STORAGE: Storage = Storage([0; fstart_acpi::smbios::BUFFER_SIZE]);

    let apob = ctx.memory.apob;
    let regions = apob
        .and_then(|apob| sysmap::first_system_memory_map(apob).ok()?.sorted().ok())
        .and_then(|map| {
            sysmap::memory_map(Phoenix::psp(ctx.hw), map.top, map.holes().iter().copied()).ok()
        })
        .map(|regions| dram_ranges(&regions))
        .unwrap_or_default();
    let threads = fstart_driver_amd::ccx::Thread::current().threads_per_core();
    // SAFETY: firmware BSS in the reserved early region, written once.
    let storage = unsafe { &mut (*core::ptr::addr_of_mut!(STORAGE)).0 };
    let address = storage.as_ptr() as u64;
    crate::smbios::build_with(
        storage,
        &crate::smbios::System {
            soc: &SMBIOS,
            identity,
            rom_size: super::FLASH_SIZE,
            apob,
            regions: &regions,
            cpus: &silicon.cpus,
            pci,
            bridges: &[],
            ports: &[],
        },
        |apic_id| (0, apic_id / u32::from(threads)),
        || match apob.map(apob_phx::dimms) {
            Some(Ok((dimms, ecc))) => (dimms.into_iter().collect(), ecc),
            Some(Err(_)) => {
                fstart_log::warn!("phoenix: DDR5 APOB inventory invalid; omitting DIMMs");
                (Vec::new(), false)
            }
            None => (Vec::new(), false),
        },
    )
    .inspect_err(|what| fstart_log::error!("phoenix: SMBIOS: {}", *what))
    .ok()
    .map(|_| address)
}
