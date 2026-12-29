// SPDX-License-Identifier: MIT OR Apache-2.0
//! The AM4 silicon init as the steps of [`Init`]: the FCH's reset tasks,
//! the fabric, NBIO, SMU and USB, the board's links with the Promontory
//! chipset behind one of them, the cores, and the vendor's late order.
use super::psp::Psp;
use super::{Am4, ECAM, ECAM_BUSES, PACKAGE_AM4};
use crate::iod::{Variant, cores::Cores};
use crate::silicon::{
    self,
    hw::{Pci, Smu},
};
use crate::smm::{PspLink, PspService, sw::PSP_SMM_INFO};
use crate::soc::{Ctx, DieInit, Entered, Fabric, Hw, Init};
use fstart_arch::x86::{
    cpu::{amd::smm::InstalledTseg, msr::NativeMsr},
    mp::MpHandle,
};
use fstart_core::description::PciRootInfo;
use fstart_driver_amd::{
    ccx::{self, mp::Fam17hCpu, tsc::Tsc},
    cpu::Identity,
    df::{plan::RootBridgePlan, v3::Df3},
    dxio::{lanes::Engine, ports::am4::TrainedPorts, wire::MAX_ENGINES},
    fch::{FchHw, huashan::client, smi, sx, taishan},
    nbio::{Nbio, iohc::DramTops},
};
use fstart_pci::{PciAddress, PciEcam};

/// The DXIO engines of the board's lanes.
pub type Engines = heapless::Vec<Engine<'static>, MAX_ENGINES>;

/// A board's configuration of its AM4 SoCs, by IP block.
#[derive(Clone, Copy)]
pub struct Config {
    /// The fabric, the NBIO, the cores and the links.
    pub silicon: silicon::Policy,
    pub fch: client::Policy<'static>,
    pub power: super::Power,
    pub links: super::Links,
    pub chipset: super::Chipset,
    /// The board's values of [`crate::noncar::flash::OPTIONS`], or the user's.
    pub flash: crate::noncar::flash::Options,
}

/// The steps' context: the socket adds nothing to it.
pub(super) type Context = silicon::Ctx<()>;

/// The die's handles once its fabric and NBIO are up.
pub struct Die {
    pub(super) ctx: Context,
    pub(super) nbio: Nbio<Pci>,
    /// The NBIO's IOAPIC.
    pub(super) ioapic: u32,
    pub(super) smu: Smu,
    pub(super) cores: Cores,
    pub(super) psp: Psp,
    /// The capabilities of the PSP's firmware TPM, if it said.
    ftpm: Option<u32>,
}

/// The die with its links trained.
pub struct Trained {
    pub(super) die: Die,
    pub(super) ports: TrainedPorts,
}

/// The die with the chipset and the FCH's environment up.
pub struct Up {
    pub(super) die: Die,
    pub(super) ports: TrainedPorts,
    /// The chipset's state, if it runs.
    chipset: Option<fstart_driver_amd::promontory::BootState>,
    /// The SATA controllers in use.
    sata: client::sata::Active,
    bsp_apic: u8,
}

impl<V: Variant> Init for Am4<V> {
    const NAME: &'static str = V::NAME;

    type Config = Config;
    type Identity = Identity;
    type Hw = Hw<Self>;
    type Lanes<'a> = &'a Engines;
    type Runtime = ();
    type FchUp = Die;
    type Trained = Trained;
    type Chipset = Up;
    type Cpu = Fam17hCpu<Self, ccx::init::Threads>;
    type State = Up;

    fn enter(config: &Config, msr: &NativeMsr) -> Entered<Self> {
        Hw::enter(msr, ECAM, ECAM_BUSES, |fch, _| {
            client::before_console(fch, &config.fch);
            Ok(())
        })
    }

    fn identify(_: &Hw<Self>, _: &Config, clock: Option<Tsc>) -> Result<Identity, &'static str> {
        let (signature, _, _, _) = fstart_arch::x86::cpuid(1);
        let package = fstart_arch::x86::cpuid(0x8000_0001).1 >> 28;
        let mhz = clock.map_or(0, |clock| clock.mhz());
        let identity = Identity::from_signature(signature)
            .ok()
            .filter(|cpu| cpu.silicon() == V::SILICON && package == u32::from(PACKAGE_AM4))
            .filter(|_| mhz != 0)
            .ok_or("CPU identification")?;
        fstart_log::info!(
            "{}: CPU {} ({:#x}), TSC {} MHz",
            V::NAME,
            identity.revision.name(),
            signature,
            mhz
        );
        Ok(identity)
    }

    fn pci_segment(_: &Hw<Self>) -> PciRootInfo {
        PciRootInfo {
            segment: 0,
            ecam_base: ECAM,
            bus_start: 0,
            bus_end: (ECAM_BUSES - 1) as u8,
        }
    }

    fn psp(_: &Hw<Self>) -> fstart_driver_amd::psp::Variant {
        V::SILICON.into()
    }

    /// The SMU, which the FCH's USB needs, then the fabric and the NBIO.
    fn init_fch(ctx: &Ctx<'_, Self>) -> Result<Die, &'static str> {
        let config = ctx.config;
        let mut die = Context::new(
            ctx.identity,
            ctx.clock,
            Self::pci_segment(ctx.hw),
            config.silicon,
            (),
            *ctx.memory.apob.ok_or("APOB")?,
            DramTops {
                tom: ctx.memory.top_mem,
                tom2: ctx.memory.top_mem2,
            },
        );
        let (smu, cores) = super::power::package::<V>(&die)?;
        super::fch::reset(&die, &smu, &config.fch)?;
        silicon::data_fabric::<Df3, _>(&mut die)?;
        super::links::fabric(&die);
        let (nbio, ioapic) = super::links::nbio(&mut die, config.links.hda_verbs)?;
        let mut psp = super::psp::open(&die)?;
        let ftpm = super::psp::query(&mut psp, &ctx.clock);
        Ok(Die {
            ctx: die,
            nbio,
            ioapic,
            smu,
            cores,
            psp,
            ftpm,
        })
    }

    async fn train_dxio<'a, 'b>(
        ctx: &'a Ctx<'a, Self>,
        mut die: Die,
        engines: Self::Lanes<'b>,
    ) -> Result<Trained, &'static str> {
        let ports = super::links::train::<V>(&mut die, engines, &ctx.config.links).await?;
        Ok(Trained { die, ports })
    }

    /// The chipset, whose firmware goes over the link just trained, then
    /// the FCH's environment and the SMU's power table.
    fn init_chipset(
        ctx: &Ctx<'_, Self>,
        Trained { mut die, ports }: Trained,
        (): (),
    ) -> Result<Up, &'static str> {
        // SAFETY: the boot flash below 4 GiB, read only.
        let flash = unsafe { super::layout::LAYOUT.flash.as_slice() };
        let chipset =
            super::chipset::initialize(&mut die, &ctx.config.chipset, ports.early_link(), flash);
        super::psp::end_of_early_init(&mut die.psp, &ctx.clock);
        let sata = super::fch::environment(&die.ctx, &die.smu, &ctx.config.fch)?;
        super::power::publish::<V>(&die, &ctx.config.power, &ports)?;
        Ok(Up {
            die,
            ports,
            chipset,
            sata,
            bsp_apic: 0,
        })
    }

    fn cpu_driver(
        _: &Ctx<'_, Self>,
        up: &mut Up,
        microcode: Option<&'static [u8]>,
    ) -> Result<Self::Cpu, &'static str> {
        let Die {
            ctx,
            nbio,
            smu,
            cores,
            ..
        } = &mut up.die;
        let threads = cores.driver::<V, _>(
            ctx,
            core::slice::from_ref(smu),
            [nbio.psp_bar(), None],
            microcode,
        )?;
        // The flow installed the MTRRs with the memory map.
        Ok(Fam17hCpu::ccx_sequence(V::NAME, threads, ccx::init::start_thread).with_routing())
    }

    fn threads(_: &Ctx<'_, Self>, up: &Up) -> Result<u16, &'static str> {
        Ok(up.die.cores.threads())
    }

    fn release_aps(_: &Ctx<'_, Self>, up: &Up, aps: u16) -> Result<(), u32> {
        up.die
            .cores
            .release::<V>(core::slice::from_ref(&up.die.smu), aps)
    }

    fn cpu_errors(cpu: &Self::Cpu) -> u32 {
        cpu.errors()
    }

    fn cpus_up(
        ctx: &Ctx<'_, Self>,
        mut up: Up,
        mp: &MpHandle,
        apic_ids: &[u32],
    ) -> Result<Up, &'static str> {
        super::power::cpus_up::<V>(&mut up.die, &ctx.config.power, mp, apic_ids)?;
        up.bsp_apic = apic_ids.first().copied().unwrap_or(0) as u8;
        Ok(up)
    }

    fn fabric<'a>(ctx: &Ctx<'_, Self>, up: &'a Up) -> Fabric<'a> {
        Fabric {
            segment: Self::pci_segment(ctx.hw),
            segments: 1,
            bridges: &up.die.ctx.plan.root_bridges,
        }
    }

    fn display_port(_: &Ctx<'_, Self>, up: &Up, _: &PciEcam) -> Option<PciAddress> {
        crate::soc::display_port(&up.die.ctx.ports)
    }

    fn route_legacy_vga(_: &Ctx<'_, Self>, up: &Up, root: &RootBridgePlan) {
        // SAFETY: the BSP owns the die's DF until the payload.
        let nodes = unsafe { up.die.ctx.df.each(&up.die.ctx.topology.nodes) };
        fstart_driver_amd::df::program::vga::<Df3, _>(&nodes, root.fabric_id);
    }

    fn after_resources(
        ctx: &Ctx<'_, Self>,
        up: &mut Up,
        pci: &PciEcam,
    ) -> Result<(), &'static str> {
        super::links::pci_done(&up.die, &up.ports, &ctx.config.links, pci);
        Ok(())
    }

    fn ready_to_boot(ctx: &Ctx<'_, Self>, up: &mut Up, pci: &PciEcam) -> Result<(), &'static str> {
        if let Some(state) = up.chipset {
            super::chipset::finish(&up.die.ctx, &ctx.config.chipset, pci, state);
        }
        ctx.hw.init_ioapics(up.bsp_apic, |_| up.die.ioapic);
        super::fch::late(&up.die.ctx, &ctx.config.fch, &up.sata);
        fstart_driver_amd::df::program::ready_to_boot(&up.die.ctx.df, &up.die.ctx.topology.nodes);
        Ok(())
    }

    fn finalize(ctx: &Ctx<'_, Self>, up: &mut Up) -> Result<(), &'static str> {
        (up.die.psp.lock_df(&ctx.clock)).map_err(super::psp::failed)
    }

    fn boot_done(ctx: &Ctx<'_, Self>, up: &mut Up) -> Result<(), &'static str> {
        // SAFETY: the flow is done with the CPUs and SMM is locked.
        unsafe { up.die.psp.ready_to_boot(&ctx.clock) }.map_err(super::psp::failed)
    }
}

impl<V: Variant> DieInit for Am4<V> {
    type Smm = PspService;
    const SMM_BASE_LOCK: bool = true;

    fn smi(_: &Ctx<'_, Self>, _: &Up) -> smi::Config {
        smi::Config {
            ports: taishan::ACPI_PORTS,
            command: smi::APM_CNT,
            acpi_enable: smi::ACPI_ENABLE,
            acpi_disable: smi::ACPI_DISABLE,
            gevents: 0,
            version: sx::Version::Huashan,
        }
    }

    fn smm(ctx: &Ctx<'_, Self>, up: &Up) -> Result<PspService, &'static str> {
        Ok(PspService {
            psp: PspLink::new(up.die.ctx.psp_bar)?,
            nv: super::flash::psp_nv(V::NAME, &ctx.hw.fch, ctx.clock),
        })
    }

    fn smm_installed(
        ctx: &Ctx<'_, Self>,
        up: &mut Up,
        _: &InstalledTseg,
        smm: &PspService,
    ) -> Result<(), &'static str> {
        smi::route_psp(ctx.hw.fch.acpi());
        smm.psp.register(V::NAME, &ctx.clock, || {
            smi::software_smi(ctx.hw.fch.io(), PSP_SMM_INFO)
        })?;
        // The TPM keeps its state through the handler.
        if !ctx.board.discrete_tpm
            && let Some(caps) = up.die.ftpm
        {
            if smm.nv.is_some() {
                super::psp::start_ftpm(&up.die.ctx, caps)?;
            } else {
                fstart_log::warn!("tpm: the PSP has no flash, no fTPM");
            }
        }
        Ok(())
    }
}
