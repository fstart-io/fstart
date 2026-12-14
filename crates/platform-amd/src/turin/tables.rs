// SPDX-License-Identifier: MIT OR Apache-2.0
//! ACPI and SMBIOS tables for Turin (`Brh<V>`), gathered for the shared
//! builders (`crate::acpi` and `crate::smbios`).
extern crate alloc;

use alloc::vec::Vec;

use super::{Brh, Variant, init::State};
use crate::{
    acpi,
    flow::{Ctx, Silicon, Tables},
    rs, smbios,
};
use fstart_arch::x86;
use fstart_driver_amd::{
    apob::{brh as apob_brh, nps, sysmap},
    df::v4,
    fch::FchHw,
    psp,
};
use fstart_pci::{PciEcam, ecam::GlobalEcam};

pub(super) fn build<V: Variant>(
    ctx: &Ctx<'_, Brh<V>>,
    silicon: &mut Silicon<Brh<V>>,
    pci: &PciEcam,
    identity: &acpi::SmbiosIdentity<'_>,
    board: acpi::Board,
) -> Tables {
    let state: &State = &silicon.state;
    let soc = acpi::SocAcpi {
        bridges: &[],
        ..rs::acpi::soc(state.pm_base, true)
    };
    let s5 =
        fstart_core::description::AcpiSleepControl::new(soc.ports.control, acpi::S5_SLEEP_TYPE);
    let Some(apob) = ctx.memory.apob else {
        fstart_log::error!("turin: missing APOB for tables");
        return Tables {
            rsdp: None,
            smbios: None,
            s5,
        };
    };
    let extra: Vec<_> = state
        .einj
        .map(|einj| {
            fstart_acpi::einj::table(
                fstart_acpi::OEM_ID,
                fstart_acpi::OEM_TABLE_ID,
                fstart_acpi::OEM_REVISION,
                &psp::einj::entries(einj.mailbox, einj.buffer),
            )
        })
        .into_iter()
        .chain(silicon.tables.iter().cloned())
        .collect();
    let Ok(map) = apob_brh::system_memory_map(apob) else {
        fstart_log::error!("turin: Brh APOB map");
        return Tables {
            rsdp: None,
            smbios: None,
            s5,
        };
    };
    let Ok(memory) = apob_brh::memory_regions(&map) else {
        fstart_log::error!("turin: Brh memory regions");
        return Tables {
            rsdp: None,
            smbios: None,
            s5,
        };
    };
    let usable: Vec<_> = ctx
        .memory
        .e820
        .entries()
        .iter()
        .filter(|entry| entry.kind == fstart_core::services::memory_detect::E820Kind::Ram as u32)
        .map(|entry| sysmap::Region {
            base: entry.addr,
            size: entry.size,
            kind: sysmap::RegionKind::Ram,
        })
        .collect();
    let numa = (|| {
        let nps = nps::nps(apob).ok()?;
        let mut ccds = Vec::new();
        for socket in 0..state.sockets {
            let core_map = apob_brh::core_map(apob, socket).ok()?;
            ccds.extend(core_map.cores().flat_map(|(ccd, _, core)| {
                core.threads
                    .into_iter()
                    .filter(|t| *t)
                    .map(move |_| (socket, ccd.id))
            }));
        }
        if ccds.len() != silicon.cpus.apic_ids.len() {
            return None;
        }
        let decode = fstart_driver_amd::df::brh::dram_domains_multi(state.sockets, |s| {
            // SAFETY: BSP owns every DF indirect pair; read-only before lock.
            unsafe { v4::Df::new(GlobalEcam, s) }
        })?;
        super::numa::domains_multi(nps, state.sockets, &decode, &usable, &ccds).ok()
    })();
    if numa.is_none() {
        fstart_log::warn!("turin: incomplete DRAM locality; no SRAT/SLIT");
    }
    let mut cppc = acpi::cppc::aml(ctx.board.native_cppc, &silicon.cpus);
    let mut cpu: Vec<_> = silicon
        .cpus
        .apic_ids
        .iter()
        .enumerate()
        .map(|(i, &apic_id)| acpi::Cpu {
            apic_id,
            domain: numa.as_ref().map_or(0, |numa| numa.cpus[i]),
            aml: cppc.next().unwrap_or_default(),
        })
        .collect();
    // Primary thread of every core first, then SMT siblings, matching rs/tables.rs.
    cpu.sort_unstable_by_key(|c| (c.apic_id & 1, c.apic_id));
    let domains: Option<Vec<_>> = numa.as_ref().map(|numa| {
        let per_socket = usize::from(numa.nps.domains_per_socket().unwrap_or(1));
        (0..numa.domains)
            .map(|d| {
                let socket = if numa.nps == nps::Nps::Nps0 {
                    0
                } else {
                    (d / per_socket) as u8
                };
                acpi::Domain::cpu(socket)
            })
            .collect()
    });
    let affinity: Vec<_> = numa
        .iter()
        .flat_map(|numa| &numa.memory)
        .map(|&(base, end, domain)| acpi::MemoryAffinity { base, end, domain })
        .collect();
    let all = &state.bars;
    let root_bridges: Vec<_> = pci
        .roots()
        .iter()
        .zip(&state.bars)
        .zip(&state.plan.root_bridges)
        .map(|((root, bars), plan)| acpi::RootBridgeAcpi {
            root,
            fch: plan.primary,
            domain: numa
                .as_ref()
                .and_then(|numa| super::numa::ios_domain_for(numa.nps, plan.socket, plan.index)),
            ioapic: Some(bars.ioapic),
            ioapic_features: bars.features,
            routes: Some(&bars.routes),
            iommu: bars.iommu.map(|i| acpi::Iommu {
                base: i.base,
                registers: fstart_acpi::ivrs::IommuRegisters {
                    capability: i.capability,
                    range: i.range,
                    misc: i.misc,
                    control: i.control,
                    efr: i.efr,
                    efr2: i.efr2,
                    counter_config: i.counter_config,
                },
                also: None,
            }),
            // A small IOHC's IVHD entries go to its socket's large IOHC IOMMU.
            iommu_host: bars
                .iommu
                .is_none()
                .then(|| bars.rb.checked_sub(4))
                .flatten()
                .and_then(|host| {
                    all.iter().position(|other| {
                        other.socket == bars.socket && other.rb == host && other.iommu.is_some()
                    })
                }),
            bridges: None,
            cxl: None,
        })
        .collect();
    let threads = fstart_driver_amd::ccx::Thread::current().threads_per_core();
    // SAFETY: BSP reading architectural C-state MSRs.
    let msr = unsafe { x86::cpu::msr::NativeMsr::new() };
    let fch = &ctx.hw.fch;
    let mut sb_aml = match fstart_driver_amd::fch::aml::FchAcpi::read(fch.mmio(), fch.io()).sb_aml()
    {
        Ok(aml) => aml,
        Err(_) => {
            fstart_log::error!("turin: Brh FCH AML");
            return Tables {
                rsdp: None,
                smbios: None,
                s5,
            };
        }
    };
    sb_aml.extend_from_slice(&silicon.aml);
    let abl = crate::acpi::apei::abl_errors(apob, fstart_driver_amd::apob::event::DimmBits::RS);
    let rsdp = crate::memory::dma_alloc(0x8_0000, 4096)
        .ok()
        .and_then(|storage| {
            acpi::install(
                &acpi::Soc {
                    soc: &soc,
                    pci: <Brh<V> as crate::soc::Init>::pci_segment(ctx.hw),
                    cpus: &cpu,
                    fch_ioapic_id: 0,
                    root_bridges: &root_bridges,
                    numa: domains.as_deref().map(|domains| acpi::Numa {
                        domains,
                        memory: &affinity,
                        phys_addr_bits: x86::physical_address_bits() as u8,
                    }),
                    cstates: fstart_driver_amd::ccx::power::cstate_info(&msr),
                    threads_per_core: threads,
                    devices: &silicon.devices,
                    ivrs_devices: &[],
                    sb_aml: &sb_aml,
                    tables: &extra,
                    abl: &abl,
                    claimed_mmio: &[],
                    firmware_first: None,
                    platform_errors: &[],
                },
                None,
                ctx.board,
                &board,
                storage,
            )
            .inspect_err(|_| fstart_log::error!("turin: ACPI tables do not fit"))
            .ok()
        });
    let ranges = fstart_driver_amd::apob::smbios::dram_ranges(&memory);
    let smbios = crate::memory::dma_alloc(fstart_acpi::smbios::BUFFER_SIZE, 4096)
        .ok()
        .and_then(|storage| {
            let address = storage.as_ptr() as u64;
            smbios::build_with(
                storage,
                &smbios::System {
                    soc: &smbios::SocSmbios {
                        socket_upgrade: 0x02,
                        max_dimm_mib: ctx.config.max_dimm_mib,
                        channels_per_die: 12,
                    },
                    identity,
                    rom_size: crate::sp5::PART_SIZE,
                    apob: Some(apob),
                    regions: &ranges,
                    cpus: &silicon.cpus,
                    pci,
                    bridges: &[],
                    ports: &[],
                },
                |id| {
                    let socket = if state.sockets > 1 && state.socket_shift > 0 {
                        (id >> state.socket_shift) as u8
                    } else {
                        0
                    };
                    let mask = if state.socket_shift > 0 && state.socket_shift < 32 {
                        (1u32 << state.socket_shift) - 1
                    } else {
                        u32::MAX
                    };
                    (socket, (id & mask) >> u32::from(threads > 1))
                },
                || match apob_brh::dimms(apob) {
                    Ok((dimms, ecc)) => (dimms.into_iter().collect(), ecc),
                    Err(_) => {
                        fstart_log::warn!("turin: DDR5 APOB inventory invalid; omitting DIMMs");
                        (Vec::new(), false)
                    }
                },
            )
            .inspect_err(|_| fstart_log::error!("turin: SMBIOS build failed"))
            .ok()
            .map(|_| address)
        });
    Tables { rsdp, smbios, s5 }
}
