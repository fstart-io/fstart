// SPDX-License-Identifier: MIT OR Apache-2.0
use super::{self as soc, Config, Die, ECAM, ECAM_BUSES, MAX_DIES, NONPCI_MMIO_SIZE};
use embedded_hal::delay::DelayNs;
use fstart_arch::x86::cpu::msr::MsrAccess;
use fstart_core::services::{Timer, TimerDelay};
use fstart_driver_amd::cpu::{Package, Revision};
use fstart_driver_amd::{
    apob::Apob,
    ccx::{self, CacWeights, Thread},
    df, dxio,
    fch::{FchHw, early, irq, post, taishan},
    nbio::{self, iohc, iommu},
    psp,
    smu::v9 as smu,
};
use fstart_log::Hex;
use fstart_pci::{ConfigRegionAccess, PciAddress};
use zerocopy::IntoBytes;

const FABRIC: df::zp::FabricPolicy = df::zp::FabricPolicy {
    scrub_hours: 24,
    scrub_redirect: true,
    ras_a: None,
    ras_b: None,
    sync_flood_disable: false,
    lint_erratum_1158: true,
    global_cstate: true,
};

#[derive(Debug, Clone, Copy)]
pub struct Identity {
    pub revision: Revision,
    pub package: Package,
}

pub type Bridges = heapless::Vec<df::plan::RootBridgePlan, MAX_DIES>;

#[derive(Debug, Clone)]
pub struct State {
    pub identity: Identity,
    pub bridges: Bridges,
    pub nonpci: [u32; MAX_DIES],
    pub ioapics: [u32; MAX_DIES],
    pub psp_bars: [u32; MAX_DIES],
    pub cac_weights: Option<CacWeights>,
    pub name: ccx::brand::Name,
    pub memory_encryption: bool,
}
impl State {
    pub fn cpu_policy(&self) -> ccx::zp::CpuPolicy {
        ccx::zp::CpuPolicy {
            revision: self.identity.revision,
            psp_bars: core::array::from_fn(|die| self.psp_bars.get(die).copied().unwrap_or(0)),
            ecam: (super::ECAM, super::ECAM_BUSES),
            cac_weights: self.cac_weights,
            name: Some(self.name),
            memory_encryption: self.memory_encryption,
        }
    }
}

#[repr(C, align(4096))]
pub struct SmuPages(pub [[u8; 4096]; 2 * MAX_DIES]);
#[repr(C, align(64))]
pub struct SmuPolicy(pub [u8; 0x80]);

pub fn fch_pre_init(fch: &impl FchHw) -> Result<(), early::Error> {
    taishan::pre_init(fch, true)
}

pub fn fch_early_init(fch: &impl FchHw, config: &Config) {
    early::set_power_failure_state(fch, config.fch.power_failure);
}

pub fn pre_mp_reset<P: ConfigRegionAccess + Copy>(
    dies: &[Die<P>],
    fch: &impl FchHw,
    identity: Identity,
    (top_mem, top_mem2): (u64, Option<u64>),
    apob: Option<&Apob>,
    timer: &impl Timer,
) -> Result<(Bridges, [u32; MAX_DIES]), &'static str> {
    let clock = &mut TimerDelay(timer);
    let Identity { revision, package } = identity;
    let count = dies.len() as u8;
    let tom2 = top_mem2.unwrap_or(0);
    let plan = df::zp::route_resources(dies, (ECAM, ECAM_BUSES), top_mem, tom2)
        .map_err(|_| "DF MMIO plan")?;
    for r in &plan.mmio {
        fstart_log::debug!(
            "DF MMIO pair {}: {}..{} -> {}",
            r.pair,
            Hex(r.window.base),
            Hex(r.window.end()),
            Hex(r.fabric_id.into())
        );
    }
    let mut bridges = Bridges::new();
    let mut nonpci = [0; MAX_DIES];
    for (i, rb) in plan.root_bridges.iter().enumerate().take(MAX_DIES) {
        let pool = rb.below_pools.non_pci;
        if pool.size != u64::from(NONPCI_MMIO_SIZE) || pool.end() > 1 << 32 {
            return Err("non-PCI MMIO pool");
        }
        let _ = bridges.push(*rb);
        nonpci[i] = pool.base as u32;
    }
    if bridges.len() != dies.len() {
        return Err("DF plan root bridges");
    }
    for die in dies {
        df::zp::early_init(&die.df(), count, revision, &FABRIC);
    }
    if let Some(apob) = apob {
        for die in dies {
            let present = df::zp::populated_channels(apob, 0, die.index());
            let scrub = df::zp::scrub_init(&die.df(), (0, die.index()), present, &FABRIC);
            if let Some((rate, size)) = scrub {
                fstart_log::debug!("DF {}: scrub rate {} for {}", die.index(), rate, Hex(size));
            }
        }
    }

    taishan::reset_init(fch, revision);
    taishan::sata::reset(&dies[0].smn(), clock);
    taishan::multi::reset(fch, dies, package, |die| nonpci[usize::from(die)], clock);
    Ok((bridges, nonpci))
}

pub struct Trained {
    bridges: Bridges,
    nonpci: [u32; MAX_DIES],
    ioapics: [u32; MAX_DIES],
    psp_bars: [u32; MAX_DIES],
    name: ccx::brand::Name,
}

#[expect(
    clippy::too_many_arguments,
    reason = "the dies, services and buffers of DXIO training"
)]
pub async fn pre_mp_dxio<P: ConfigRegionAccess + Copy>(
    dies: &[Die<P>],
    fch: &impl FchHw,
    msr: &impl MsrAccess,
    config: &Config,
    identity: Identity,
    (top_mem, top_mem2): (u64, Option<u64>),
    (bridges, nonpci): (Bridges, [u32; MAX_DIES]),
    buffers: &'static mut dxio::zp::Buffers<MAX_DIES>,
    timer: &impl Timer,
) -> Result<Trained, &'static str> {
    let clock = &mut TimerDelay(timer);
    let Identity { revision, .. } = identity;
    for die in dies {
        nbio::zp::early_init(die, revision);
        // A locked BAR gets reported as a fixed resource by the root complex.
        let psp = nonpci[usize::from(die.index())] + soc::NONPCI_PSP;
        if let Err(bar) = iohc::map_psp(&die.smn(), psp) {
            fstart_log::error!(
                "PSP BAR of die {} is locked at {}",
                die.index(),
                Hex(bar.into())
            );
        }
    }
    ccx::zp::bsp_init(msr, revision, Thread::current());
    let name = smu::name(&dies[0], clock).await;
    for die in dies {
        iohc::dram_map(die, top_mem as u32, top_mem2);
    }
    post(fch, 0x40);

    let mut ioapics = [0; MAX_DIES];
    for die in dies {
        // The NBIO IOAPIC 1 MiB below the top of the pool (0xfeb00000 on
        // die 0). The vendor firmware sets its ID to 0x81 + die; the ACPI
        // code assigns the IDs.
        let nonpci = nonpci[usize::from(die.index())];
        let ioapic = nonpci + soc::NONPCI_IOAPIC;
        iohc::IOAPIC_BAR.map(&die.smn(), ioapic);
        ioapics[usize::from(die.index())] = ioapic;
        let iommu = iommu::Base::new((nonpci + soc::NONPCI_IOMMU).into());
        iommu::init_bar(die, iommu.ok_or("non-PCI MMIO pool")?);
    }
    let psp_bars = psp::bars(dies);

    // SAFETY: BSP-only; the DMA buffer is reserved below 4 GiB.
    let topology = unsafe {
        dxio::zp::init(
            dies,
            &config.dxio.descriptors,
            config.subsystem_id,
            ECAM_BUSES,
            buffers,
            timer,
        )
        .await
    }
    .map_err(|_| "DXIO training")?;
    for port in topology[0].ports.iter().flatten() {
        fstart_log::info!(
            "PCIe {}.{}: lanes {}-{} {}",
            port.device,
            port.function,
            port.start_lane,
            port.end_lane,
            if port.trained { "trained" } else { "no link" }
        );
    }
    Ok(Trained {
        bridges,
        nonpci,
        ioapics,
        psp_bars,
        name,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "the dies, services and SMU tables of the pre-MP finish"
)]
pub fn pre_mp_finish<P: ConfigRegionAccess + Copy>(
    dies: &[Die<P>],
    fch: &impl FchHw,
    config: &Config,
    identity: Identity,
    apob: Option<&Apob>,
    trained: Trained,
    smu_pages: &'static mut SmuPages,
    smu_policy: &'static mut SmuPolicy,
    timer: &impl Timer,
) -> State {
    let clock = &mut TimerDelay(timer);
    let Identity { revision, package } = identity;
    let Trained {
        bridges,
        nonpci,
        ioapics,
        psp_bars,
        name,
    } = trained;
    let count = dies.len() as u8;
    let devices = &config.fch.devices;
    taishan::usb::init(&dies[0].smn(), 0, package, clock);
    taishan::multi::usb(dies, devices, package, clock);
    let table = smu::PolicyTable::new(&smu::Policy::default());
    smu_policy.0[..table.as_bytes().len()].copy_from_slice(table.as_bytes());
    let page = |i: usize| smu_pages.0[i].as_ptr() as u64;
    let die_page = |offset: usize| {
        move |die: usize| {
            if die < MAX_DIES {
                page(offset + die)
            } else {
                0
            }
        }
    };
    let buffers = smu::DmaBuffers {
        policy: smu_policy.0.as_ptr() as u64,
        agm_log: core::array::from_fn(die_page(0)),
        perfmon: core::array::from_fn(die_page(MAX_DIES)),
    };
    // SAFETY: the pages and the policy are reserved DRAM below 4 GiB.
    if unsafe { smu::init(dies, &buffers, clock) }.is_err() {
        fstart_log::error!("zeppelin: SMU initialization failed");
    }
    let cac_weights = smu::cac_weights(&dies[0], clock).ok();
    let sockets = df::zp::sockets(&dies[0].df());
    for die in dies {
        if let Some(apob) = apob {
            df::zp::late_init(
                &die.df(),
                (count, sockets),
                (revision, package),
                df::zp::pie_power_flag(apob),
                &FABRIC,
            );
        }
    }
    for die in dies {
        nbio::zp::pre_enumeration_init(die);
    }
    fstart_driver_amd::fch::acpimmio::acpi_decode(fch.acpi(), taishan::ACPI_PORTS);
    taishan::env_init(
        fch,
        &dies[0].smn(),
        config.subsystem_id,
        config.fch.spread_spectrum,
    );
    if devices[0].sata {
        taishan::sata::init(
            fch.acpi(),
            fch.io(),
            0,
            &dies[0].smn(),
            config.subsystem_id,
            clock,
        );
    }
    taishan::multi::xgbe_init(&dies[0].smn());
    taishan::multi::env(
        fch,
        dies,
        devices,
        |die| nonpci[usize::from(die)],
        config.subsystem_id,
        clock,
    );
    post(fch, 0x41);
    State {
        identity,
        bridges,
        nonpci,
        ioapics,
        psp_bars,
        cac_weights,
        name,
        memory_encryption: config.ccx.memory_encryption,
    }
}

pub fn cpus_up<P: ConfigRegionAccess + Copy>(dies: &[Die<P>], delay: &mut impl DelayNs) {
    if smu::aps_ready(dies, delay).is_err() {
        fstart_log::error!("zeppelin: SMU messages after AP launch failed");
    }
    if smu::ccx_done_all(dies, delay).is_err() {
        fstart_log::error!("zeppelin: SMU CCX-done messages failed");
    }
}

pub fn route_interrupts(fch: &impl FchHw, config: &Config) -> Result<(), &'static str> {
    irq::write_routing(fch.io(), config.fch.irq_routes).map_err(|_| "PCI interrupt routing")
}

pub fn after_resources(fch: &impl FchHw) {
    fstart_driver_amd::fch::acpimmio::acpi_ports(fch.acpi(), taishan::ACPI_PORTS);
}

pub fn ready_to_boot<P: ConfigRegionAccess + Copy>(
    dies: &[Die<P>],
    fch: &impl FchHw,
    sata: Option<PciAddress>,
) {
    if let Some(sata) = sata {
        taishan::sata::late(&dies[0].smn(), 0, dies[0].pci(), sata);
    }
    taishan::multi::late(dies, |_| None);
    taishan::late_init(fch);
}

pub fn end_of_post<P: ConfigRegionAccess + Copy>(dies: &[Die<P>]) {
    for die in dies {
        df::zp::disable_ext_cfg(&die.df());
    }
}
