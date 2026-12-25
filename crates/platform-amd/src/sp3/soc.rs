//! What the SoCs of the SP3 socket share on the flow ([`crate::flow`]):
//! [`crate::naples::Naples`], [`crate::rome::Rome`] and
//! [`crate::milan::Milan`] each implement [`Init`] and
//! [`crate::flow::Soc`] with the functions here: the socket's handles and
//! FCH reset tasks, its configuration, and the flow's services for it (the
//! flash windows and the APOB behind them, the options, the memory map, the
//! TPM, SMM with RAS and EINJ, and the tables).
//!
//! One reset image carries every SoC the board supports: [`start`]
//! returns the running one ([`Start`]). A CPU this build does not carry
//! halts at POST 13 before the console (its FCH bring-up is not compiled
//! in); one the board does not list halts after logging.
//!
//! Every step writes a POST code to port 80h and logs its name; a failing
//! step logs and halts (the last POST code shows where).
//!
//! | POST | Step |
//! |---|---|
//! | 10 | ECAM |
//! | 11 | FCH reset tasks, board LPC/SIO |
//! | 31 | console (the flow's) |
//! | 13 | CPU identity |
//! | 14 | APOB |
//! | 15 | memory map, MTRRs |
//! | 16 | TPM: measured boot starts (`Board::DISCRETE_TPM`) |
//! | 48 | boot media (the FFS, with the microcode MP loads) |
//! | 32 | the memory map is done (the flow's) |
//! | 20/21 | DF plan + maps / DF init |
//! | 30/31/32 | NBIO / SMU / FCH secondaries and USB; board pads and GPIO |
//! | 38 | DXIO |
//! | 40 | FCH env |
//! | 50 | MP + CCX |
//! | 58 | SMM |
//! | 60 | PCI enumeration |
//! | 70 | ACPI |
//! | 80 | ReadyToBoot |
//! | 43/44 | locked / the APs are parked (the flow's) |
//! | 90 | payload |
extern crate alloc;

use crate::silicon::hw::{self, PrimaryFch};
use crate::soc::{Entered, Init};
use crate::sp3::silicon::steps;
use crate::sp3::silicon::{self, Generation, Identity, NumaPlan};
use fstart_arch::x86::cpu::msr::NativeMsr;
use fstart_arch::x86::mp::MpHandle;
use fstart_core::description::PciRootInfo;
use fstart_driver_amd::df::Version;
use fstart_driver_amd::df::topology::MAX_ROOT_BRIDGES;
use fstart_driver_amd::dxio::lanes::Engine;
use fstart_driver_amd::dxio::wire::MAX_ENGINES;
use fstart_driver_amd::fch::FchHw;
use fstart_driver_amd::fch::gpio::Pad;
use fstart_driver_amd::nbio::Nbio;
use fstart_driver_amd::nbio::iohc::DramTops;

use super::board::Gpio;
use super::flow::{self as parts, step};
use super::layout;
use crate::flow::{Ctx, Early, Mapped, Reserved, Silicon as Up, Stage, Tables};
use crate::layout::Region;

/// The board's DXIO engines, what the SP3 SoCs train.
pub type Engines = heapless::Vec<Engine<'static>, MAX_ENGINES>;

/// A SoC of the SP3 socket on the flow: what a board's flow is generic
/// over, `fn flow<S: Socket>(id: Identified<Board, S>) -> !`.
pub trait Socket:
    crate::flow::Soc<Config = Config, Hw = Hw, Runtime = (), Flow = Flow>
    + for<'a> Init<Lanes<'a> = &'a Engines>
{
}

/// The per-SoC silicon steps the SP3 flow glue ([`Init`] and
/// [`crate::flow::Soc`] below) calls, in the flow's order. Naples
/// ([`crate::naples`]) and the IOD SoCs ([`crate::iod`]) implement it; the
/// silicon of each stays in its own module.
pub trait Steps: Sized + 'static + Send + Sync + fstart_driver_amd::ccx::microcode::Family {
    /// The log prefix.
    const NAME: &'static str;
    /// The Data Fabric layout.
    type Fabric: Version;
    /// The per-die silicon handles the steps hand on.
    type Silicon;
    /// What the flow programs across the PCIe fabric.
    const PCIE: Option<fstart_pci::pcie::FabricPolicy> = None;

    fn df_init(soc: &mut silicon::Ctx) -> Result<(), &'static str>;
    fn nbio_early(soc: &mut silicon::Ctx) -> Result<Self::Silicon, &'static str>;
    fn smu_init(soc: &mut silicon::Ctx, si: &mut Self::Silicon) -> Result<(), &'static str>;
    fn fch_secondaries(soc: &mut silicon::Ctx, si: &Self::Silicon) -> Result<(), &'static str>;
    fn dxio<'a>(
        soc: &'a mut silicon::Ctx,
        si: &'a Self::Silicon,
        engines: &'a Engines,
    ) -> impl core::future::Future<Output = Result<(), &'static str>> + 'a;
    fn fch_env(soc: &silicon::Ctx, si: &Self::Silicon) -> Result<(), &'static str>;
    fn cpu_driver(
        soc: &mut silicon::Ctx,
        si: &mut Self::Silicon,
        microcode: Option<&'static [u8]>,
    ) -> Result<fstart_driver_amd::ccx::init::Threads, &'static str>;
    fn threads(si: &Self::Silicon) -> u16;
    fn release_aps(soc: &silicon::Ctx, si: &Self::Silicon, aps: u16) -> Result<(), u32>;
    /// Whether APs are woken with INIT-SIPI-SIPI after a CPU-only retaining
    /// reset.
    fn use_sipi(_soc: &silicon::Ctx) -> bool {
        false
    }
    fn cpus_up(
        soc: &mut silicon::Ctx,
        si: &mut Self::Silicon,
        mp: &MpHandle,
        apic_ids: &[u32],
    ) -> Result<(), &'static str>;
    fn pci_pre(soc: &mut silicon::Ctx, si: &mut Self::Silicon) -> Result<(), &'static str>;
    fn pci_post(soc: &silicon::Ctx, si: &Self::Silicon) -> Result<(), &'static str>;
    fn fch_late(soc: &silicon::Ctx, si: &Self::Silicon) -> Result<(), &'static str>;
    fn usb_buses(soc: &silicon::Ctx, si: &Self::Silicon) -> Result<[u8; 8], &'static str>;
    fn usb_bus_count(soc: &silicon::Ctx) -> u8;
    fn numa(soc: &silicon::Ctx, si: &Self::Silicon) -> Option<NumaPlan>;
    fn nbios(si: &Self::Silicon) -> heapless::Vec<Nbio<hw::Pci>, MAX_ROOT_BRIDGES>;
}

pub use super::board::Config;

/// The handles of the socket's flow: the identified CPU, its ECAM segment,
/// the clock and socket 0's FCH.
pub struct Hw {
    pub identity: Identity,
    pub pci_root: PciRootInfo,
    pub timer: hw::Tsc,
    pub fch: PrimaryFch,
    /// The FCH woke from S3, which is not supported.
    resume: bool,
}

/// What the silicon steps hand on (`F`: the SoC's own handles), and the
/// SMM handler's configuration once it is installed.
pub struct State<F> {
    pub soc: silicon::Ctx,
    pub si: F,
    /// EINJ's targets, once their scratch pages are planned.
    einj: Option<super::smm::EinjConfig>,
    smm: Option<crate::smm::SmmConfig<super::smm::Sp3>>,
}

impl<F> State<F> {
    pub fn new(soc: silicon::Ctx, si: F) -> Self {
        Self {
            soc,
            si,
            einj: None,
            smm: None,
        }
    }
}

/// What the socket's services keep between the phases.
pub struct Flow {
    /// The FFS in the CPU view (ROM3), from the flash anchor.
    #[cfg(feature = "payload-uefi")]
    ffs: Region,
    /// The FFS's flash offset, for the payload's settings storage.
    #[cfg(feature = "payload-uefi")]
    ffs_offset: u32,
    #[cfg(feature = "payload-uefi")]
    pub(crate) update: Option<parts::slots::Booted>,
    tseg: Region,
    /// The size of the flash part.
    rom_size: u32,
}

/// CPUID → revision: the generation picks the silicon steps. An unknown
/// CPU or a non-SP3 package halts at POST 13 (SOC_DF §2.3: no "unknown
/// stepping = first row"); there is no console yet, as bringing it up
/// already needs the generation's FCH code.
fn identify() -> Identity {
    let signature = fstart_arch::x86::cpuid(1).0;
    let ext_ebx = fstart_arch::x86::cpuid(0x8000_0001).1;
    silicon::identify(signature, ext_ebx).unwrap_or_else(|_| {
        hw::post(0x13);
        fstart_arch::x86::boot::halt()
    })
}

impl<B, S: Socket> crate::flow::Identified<B, S> {
    /// The running CPU's generation, for the board's choice of its silicon
    /// policy.
    pub fn generation(&self) -> Generation {
        Generation::of(identify().silicon())
    }
}

impl<S: Socket> Early<S> {
    /// Socket 0's FCH, for the board's LPC decodes.
    pub fn fch(&self) -> &PrimaryFch {
        &self.hw().fch
    }
}

impl<S: Socket, P> Stage<S, P> {
    /// The running CPU's generation.
    pub fn generation(&self) -> Generation {
        Generation::of(self.hw().identity.silicon())
    }

    /// Socket 0's FCH.
    pub fn fch(&self) -> &PrimaryFch {
        &self.hw().fch
    }

    /// The calibrated clock, to pace board device transactions.
    pub fn timer(&self) -> &dyn fstart_core::services::Timer {
        &self.hw().timer
    }

    /// Configure and read the board's detect pads (M.2 SATA/PCIe detect,
    /// straps), in order, before its GPIO table.
    pub fn read_pads(&self, pads: &[Pad]) -> heapless::Vec<bool, 8> {
        let acpi = self.fch().acpi();
        pads.iter()
            .map(|pad| {
                fstart_driver_amd::fch::gpio::configure(acpi, pad);
                fstart_driver_amd::fch::gpio::read(acpi, pad.pin)
            })
            .collect()
    }

    /// The board GPIO program: the OEM pads, then the CPM table. The vendor
    /// applies both in PEI before the PCIe topology reaches DXIO
    /// (BOARD_S8030 §2 steps 3–5), so board enables and resets are in place
    /// when the links train.
    pub fn program_gpio(&self, gpio: &Gpio) {
        let acpi = self.fch().acpi();
        fstart_driver_amd::fch::gpio::configure_all(acpi, gpio.early);
        fstart_driver_amd::fch::gpio::configure_all(acpi, gpio.table);
    }
}

/// ECAM, then the reset tasks of socket 0's FCH ([`Init::enter`] of every
/// SoC of the socket).
pub(crate) fn enter<S: Init<Hw = Hw>>(config: &Config) -> Entered<S> {
    let identity = identify();
    let generation = Generation::of(identity.silicon());
    step(0x10, "ECAM");
    let pci_root = silicon::hw::enable_ecam(generation);
    let timer = hw::tsc();
    let fch = hw::primary_fch(timer);
    step(0x11, "FCH reset tasks");
    // There is no console yet; the POST code shows where.
    let resume = steps::fch_reset(&fch, generation.silicon(), &config.policy.socket)
        .unwrap_or_else(|what| parts::fail(what));
    Entered {
        hw: Hw {
            identity,
            pci_root,
            timer,
            fch,
            resume,
        },
        clock: Some(timer),
        pre_init: Ok(()),
    }
}

/// The identified CPU, logged with the console up: [`Init::identify`].
pub(crate) fn check_identity(hw: &Hw) -> Result<Identity, &'static str> {
    let generation = Generation::of(hw.identity.silicon());
    fstart_log::info!("sp3: {} console ready", generation.name());
    if hw.resume {
        // S3 needs the resume path (boot scripts, wake vector); not built.
        fstart_log::error!("sp3: S3 resume is not supported, cold booting");
    }
    step(0x13, "CPU identity");
    fstart_log::info!(
        "sp3: CPU {} ({:#x}), TSC {} MHz",
        hw.identity.revision.name(),
        hw.identity.signature,
        hw.timer.mhz()
    );
    Ok(hw.identity)
}

/// The socket's silicon context with the fabric discovered, its buses,
/// MMIO and I/O planned and routed by the rules of DF version `V`
/// ([`crate::silicon::data_fabric`]): the first part of every SoC's
/// [`Init::init_fch`].
pub(crate) fn fabric<V: Version, S: Init<Hw = Hw, Config = Config>>(
    ctx: &Ctx<'_, S>,
) -> Result<silicon::Ctx, &'static str> {
    let apob = *ctx.memory.apob.ok_or("APOB")?;
    let mut soc = silicon::Ctx::new(
        ctx.hw.identity,
        ctx.hw.timer,
        ctx.hw.pci_root,
        ctx.config.policy.silicon,
        silicon::Socket::new(ctx.config.policy.socket),
        apob,
        DramTops {
            tom: ctx.memory.top_mem,
            tom2: ctx.memory.top_mem2,
        },
    );
    step(0x20, "DF topology and maps");
    crate::silicon::data_fabric::<V, _>(&mut soc)?;
    Ok(soc)
}

impl<F> State<F> {
    /// The fabric, from the plan the DF step programmed.
    pub fn fabric(&self) -> crate::soc::Fabric<'_> {
        crate::soc::Fabric {
            segment: self.soc.pci_root,
            segments: 1,
            bridges: &self.soc.plan.root_bridges,
        }
    }

    /// The bridge of the port the board's DXIO engines attach its onboard
    /// display to ([`crate::soc::Init::display_port`]).
    pub fn display_port(&self) -> Option<fstart_pci::PciAddress> {
        crate::soc::display_port(&self.soc.ports)
    }

    /// The legacy VGA ranges to `root` on every DF node
    /// ([`crate::soc::Init::route_legacy_vga`]).
    pub fn route_legacy_vga<V: Version>(&self, root: &fstart_driver_amd::df::plan::RootBridgePlan) {
        // SAFETY: the BSP owns every node's DF until the payload.
        let nodes = unsafe { self.soc.df.each(&self.soc.topology.nodes) };
        fstart_driver_amd::df::program::vga::<V, _>(&nodes, root.fabric_id);
    }

    /// What the tables and the handoff read.
    #[cfg_attr(
        not(feature = "payload-uefi"),
        expect(
            unused_variables,
            reason = "only the UEFI launcher reads the flow's options"
        )
    )]
    fn view<'a>(&'a self, flow: &'a Flow) -> parts::Ctx<'a> {
        parts::Ctx {
            soc: &self.soc,
            #[cfg(feature = "payload-uefi")]
            ffs: flow.ffs,
            #[cfg(feature = "payload-uefi")]
            ffs_offset: flow.ffs_offset,
            #[cfg(feature = "payload-uefi")]
            update: flow.update.as_ref(),
            smm: self.smm,
        }
    }
}

/// The flash as this boot sees it, the APOB its BIOS directory names,
/// the stored options over the board's policy, the memory map with
/// TSEG, the TPM, then the FFS the flash anchor names.
pub(crate) fn map<S: crate::flow::Soc<Flow = Flow>>(
    hw: &mut Hw,
    config: &mut Config,
    board: &crate::board::Facts,
    msr: &NativeMsr,
) -> Result<Mapped<S>, &'static str> {
    let generation = Generation::of(hw.identity.silicon());
    step(0x14, "APOB");
    let parts::Flash {
        efs: flash,
        ffs,
        #[cfg(feature = "payload-uefi")]
        ffs_offset,
        size: rom_size,
        nvram,
        slot_root,
        #[cfg(feature = "payload-uefi")]
        update,
    } = parts::flash(&hw.fch, generation, hw.timer);
    let (apob, apob_span) = parts::read_apob(flash, generation);
    // The console level first, then the policy overrides, before the
    // first step that reads the policy after the FCH reset tasks (the
    // DF plan).
    let mut options = fstart_options::Report::new();
    let mut level = fstart_log::max_level();
    crate::options::resolve(
        nvram,
        &fstart_log::option::KNOBS,
        &mut level,
        &mut options,
        |_| Ok(()),
    );
    // SAFETY: BSP only, before MP.
    unsafe { fstart_log::set_max_level(level) };
    crate::options::resolve(
        nvram,
        config.options,
        &mut config.policy,
        &mut options,
        |_| Ok(()),
    );

    step(0x15, "memory map");
    let (tom, tom2) = fstart_driver_amd::ccx::msr::memory_limits(msr).map_err(|_| "TOP_MEM")?;
    let tops = crate::memory::TopOfMemory { tom, tom2 };
    let regions = parts::memory_regions(&apob, generation);
    let tseg = crate::memory::place_tseg(
        &regions,
        tops.tom,
        super::smm::TSEG_SIZE,
        &[layout::LAYOUT.early, apob_span],
    )
    .ok_or("TSEG placement")?;
    let reservations = super::memory::reservations(generation, apob_span, Some(tseg));
    let e820 = crate::memory::build("sp3", &regions, tops, &reservations).map_err(|_| "e820")?;
    parts::cache_ram(&regions);

    if board.discrete_tpm {
        step(0x16, "TPM");
        crate::tpm::start(parts::reset_image(flash, generation), true)?;
        if let Some(root) = slot_root {
            crate::tpm::measure_slot(ffs.base, &root);
        }
    }

    step(0x48, "boot media");
    crate::media::mount(e820.entries(), &layout::LAYOUT, ffs).map_err(|error| error.step())?;

    Ok(Mapped {
        top_mem: tops.tom,
        top_mem2: tops.tom2,
        apob: Some(apob),
        tseg: tseg.base,
        e820,
        ffs: ffs.base..ffs.end(),
        nvram,
        options,
        flow: Flow {
            #[cfg(feature = "payload-uefi")]
            ffs,
            #[cfg(feature = "payload-uefi")]
            ffs_offset,
            #[cfg(feature = "payload-uefi")]
            update,
            tseg,
            rom_size,
        },
    })
}

/// EINJ's scratch pages, selected with the live routing map.
pub(crate) fn smm_memory<F>(
    e820: &fstart_core::services::memory_detect::E820State,
    state: &mut State<F>,
) -> Result<Reserved, &'static str> {
    step(0x58, "SMM");
    let mut reserved = Reserved::new();
    state.einj = parts::plan_einj(&state.soc, e820, &mut reserved);
    Ok(reserved)
}

/// TSEG, SMBASE and lock on every thread with the FCH handler image, then
/// the PSP SmmInfo registration from SMM (PSP_APOB §3.3).
///
/// Order (AMD PPR 55803 §2.1.12.1, MSRC001_0111..0113, C001_0015): FCH
/// SMIs off; TValid/AValid cleared so TSEG is plain DRAM while the BSP
/// copies the handler and flushes it; then every thread (APs first, BSP
/// last) writes SMM_ADDR, SMM_MASK (TValid, WB), its own SMM_BASE and
/// sets HWCR.SmmLock, which makes all of them read-only. SMM_ADDR and
/// SMM_MASK are per core (both SMT threads write the same values), SMM_BASE
/// and HWCR per thread. Then the FCH sources, one self-SMI per thread
/// through the new entry, the PSP SMI route and SW SMI D0 (SmmInfo).
pub(crate) fn install_smm<F>(
    board: &crate::board::Facts,
    state: &mut State<F>,
    mp: &MpHandle,
    flow: &Flow,
    (usb_buses, usb_bus_count): ([u8; 8], u8),
) -> Result<(), &'static str> {
    let einj = state.einj.unwrap_or_default();
    parts::clear_einj_scratch(&einj);
    let soc = &state.soc;
    let generation = Generation::of(soc.generation);
    let psp = crate::smm::PspLink::new(soc.psp_bar)?;
    let config = crate::smm::SmmConfig {
        fch: super::smm::fch_smi(generation),
        ecam_base: soc.pci_root.ecam_base,
        bmc: board.bmc_sx_notify,
        soc: super::smm::Sp3 {
            psp,
            einj,
            usb_buses,
            usb_bus_count,
            generation,
        },
    };
    let smi = crate::smm::Smi {
        fch: &soc.fch,
        config,
        sources: super::smm::sources,
    };
    {
        use fstart_arch::x86::cpu::amd::msr::{HWCR, Hwcr, SMM_ADDR};
        use fstart_arch::x86::cpu::msr::MsrAccess;
        use tock_registers::interfaces::Readable;
        // SAFETY: HWCR and SMM_ADDR exist on every AMD64 CPU.
        let cpu = unsafe { NativeMsr::new() };
        if cpu.reg(HWCR).is_set(Hwcr::SMM_LOCK) {
            let locked_base = cpu.reg(SMM_ADDR).get();
            if locked_base != flow.tseg.base {
                fstart_log::error!(
                    "sp3: SMM already locked at {:#x}, expected {:#x}",
                    locked_base,
                    flow.tseg.base
                );
                return Err("SMM base mismatch");
            }
            fstart_log::info!(
                "sp3: SMM already locked at {:#x} across CPU-only reset; keeping retained handler",
                locked_base
            );
            super::smm::sources(&soc.fch, &config);
            state.smm = Some(config);
            state.soc.socket.smm_installed = true;
            state.soc.socket.retained_locks = true;
            return Ok(());
        }
    }
    crate::tseg::install("sp3", mp, &smi, flow.tseg.base, flow.tseg.size as u32)?;
    fstart_driver_amd::fch::smi::route_psp(soc.fch.acpi());
    // The PSP's DF lock and BootDone need the SMM info: without it the DF
    // lock breaks DMA, and the payload must not get an unlocked DF.
    psp.register("sp3", &soc.timer, || {
        fstart_driver_amd::fch::smi::software_smi(soc.fch.io(), crate::smm::sw::PSP_SMM_INFO)
    })?;
    state.smm = Some(config);
    state.soc.socket.smm_installed = true;
    Ok(())
}

pub(crate) fn tables<S: crate::flow::Soc<State = State<F>>, F>(
    board: &crate::board::Facts,
    silicon: &mut Up<S>,
    (numa, nbios): (Option<NumaPlan>, &[Nbio<hw::Pci>]),
    pci: &fstart_pci::PciEcam,
    flow: &Flow,
    smbios: &fstart_acpi::smbios::SmbiosIdentity<'_>,
    acpi: crate::acpi::Board,
) -> Tables {
    step(0x70, "ACPI");
    let state = &silicon.state;
    let view = state.view(flow);
    let rsdp = parts::handoff::acpi(&view, numa, nbios, pci, &acpi, board);
    let smbios = super::smbios::install(&view, &silicon.cpus, flow.rom_size, smbios, pci);
    Tables {
        rsdp: Some(rsdp),
        smbios: Some(smbios),
        s5: fstart_core::description::AcpiSleepControl::new(
            super::acpi::of(Generation::of(state.soc.generation))
                .ports
                .control,
            crate::acpi::S5_SLEEP_TYPE,
        ),
    }
}

/// CrabEFI keeps its variables, the option overrides among them, in the
/// settings store, and shows the options in its menu.
#[cfg_attr(
    not(feature = "payload-uefi"),
    expect(
        unused_mut,
        unused_variables,
        reason = "only the UEFI launcher writes to the handoff"
    )
)]
pub(crate) fn launch<F>(
    mut handoff: fstart_payload::Handoff<'_>,
    state: &State<F>,
    flow: &Flow,
    options: &fstart_options::Report,
) -> ! {
    step(0x90, "payload");
    fstart_log::flush();
    #[cfg(feature = "payload-uefi")]
    let view = state.view(flow);
    #[cfg(feature = "payload-uefi")]
    {
        crate::options::hand_off(
            &mut handoff,
            parts::options::storage(&view),
            Some(layout::DEFERRED_BUFFER),
            options,
        );
        // On a plain flash only the runtime service keeps the RAM.
        let plain = handoff.uefi.variable_storage.is_some()
            && Generation::of(state.soc.generation) == Generation::Rome;
        if view.update.is_some() || plain {
            use fstart_payload::crabefi::{RuntimeResetConfig, reset_mechanism};
            // Keeps RAM: the running image starts again. In a slot layout it
            // is the slot's, and the updater ends that boot with a full reset.
            handoff.uefi.runtime_reset = Some(RuntimeResetConfig {
                mechanism: reset_mechanism::X86_CF9_INIT,
                reserved: 0,
                io_or_mmio_base: 0xcf9,
            });
        }
        if let Some(booted) = view.update {
            handoff.uefi.capsule_backend = Some(parts::slots::updater(booted, &view));
        }
    }
    fstart_payload::boot(handoff)
}

impl<S: Steps> Init for S {
    const NAME: &'static str = S::NAME;

    type Config = Config;
    type Identity = Identity;
    type Hw = Hw;
    /// The DXIO engines of the board's lanes.
    type Lanes<'a> = &'a Engines;
    type Runtime = ();
    type FchUp = State<S::Silicon>;
    type Trained = State<S::Silicon>;
    type Chipset = State<S::Silicon>;
    type Cpu = fstart_driver_amd::ccx::mp::Fam17hCpu<Self, fstart_driver_amd::ccx::init::Threads>;
    type State = State<S::Silicon>;

    /// ECAM, then the reset tasks of socket 0's FCH.
    fn enter(config: &Config, _: &NativeMsr) -> Entered<Self> {
        enter(config)
    }

    fn identify(hw: &Hw, _: &Config, _: Option<hw::Tsc>) -> Result<Identity, &'static str> {
        check_identity(hw)
    }

    fn pci_segment(hw: &Hw) -> PciRootInfo {
        hw.pci_root
    }

    fn psp(hw: &Hw) -> fstart_driver_amd::psp::Variant {
        hw.identity.silicon().into()
    }

    /// The fabric, NBIO, the SMU and the secondary FCHs: everything up to
    /// DXIO. The board reads its detect pads and programs its GPIO table
    /// next.
    fn init_fch(ctx: &Ctx<'_, Self>) -> Result<State<S::Silicon>, &'static str> {
        let mut soc = fabric::<S::Fabric, Self>(ctx)?;
        step(0x21, "DF init");
        S::df_init(&mut soc)?;
        step(0x30, "NBIO early");
        let mut si = S::nbio_early(&mut soc)?;
        step(0x31, "SMU");
        S::smu_init(&mut soc, &mut si)?;
        step(0x32, "FCH secondaries, USB");
        S::fch_secondaries(&mut soc, &si)?;
        Ok(State::new(soc, si))
    }

    async fn train_dxio<'a, 'b>(
        _: &'a Ctx<'a, Self>,
        mut state: State<S::Silicon>,
        engines: Self::Lanes<'b>,
    ) -> Result<State<S::Silicon>, &'static str> {
        step(0x38, "DXIO");
        S::dxio(&mut state.soc, &state.si, engines).await?;
        Ok(state)
    }

    fn init_chipset(
        _: &Ctx<'_, Self>,
        state: State<S::Silicon>,
        (): (),
    ) -> Result<State<S::Silicon>, &'static str> {
        step(0x40, "FCH env");
        steps::fch_env(&state.soc)?;
        S::fch_env(&state.soc, &state.si)?;
        Ok(state)
    }

    fn cpu_driver(
        _: &Ctx<'_, Self>,
        state: &mut State<S::Silicon>,
        microcode: Option<&'static [u8]>,
    ) -> Result<Self::Cpu, &'static str> {
        step(0x50, "MP and CCX");
        let threads = S::cpu_driver(&mut state.soc, &mut state.si, microcode)?;
        Ok(fstart_driver_amd::ccx::mp::Fam17hCpu::ccx_sequence(
            Self::NAME,
            threads,
            fstart_driver_amd::ccx::init::thread_init,
        ))
    }

    fn threads(_: &Ctx<'_, Self>, state: &State<S::Silicon>) -> Result<u16, &'static str> {
        Ok(S::threads(&state.si))
    }

    fn release_aps(_: &Ctx<'_, Self>, state: &State<S::Silicon>, aps: u16) -> Result<(), u32> {
        S::release_aps(&state.soc, &state.si, aps)
    }

    fn use_sipi_ap_launch(_: &Ctx<'_, Self>, state: &State<S::Silicon>) -> bool {
        S::use_sipi(&state.soc)
    }

    fn cpu_errors(cpu: &Self::Cpu) -> u32 {
        cpu.errors()
    }

    fn cpus_up(
        _: &Ctx<'_, Self>,
        mut state: State<S::Silicon>,
        mp: &MpHandle,
        apic_ids: &[u32],
    ) -> Result<State<S::Silicon>, &'static str> {
        S::cpus_up(&mut state.soc, &mut state.si, mp, apic_ids)?;
        Ok(state)
    }

    fn before_enumeration(
        _: &Ctx<'_, Self>,
        state: &mut State<S::Silicon>,
    ) -> Result<(), &'static str> {
        step(0x60, "PCI enumeration");
        S::pci_pre(&mut state.soc, &mut state.si)
    }

    fn fabric<'a>(_: &Ctx<'_, Self>, state: &'a State<S::Silicon>) -> crate::soc::Fabric<'a> {
        state.fabric()
    }

    fn display_port(
        _: &Ctx<'_, Self>,
        state: &State<S::Silicon>,
        _: &fstart_pci::PciEcam,
    ) -> Option<fstart_pci::PciAddress> {
        state.display_port()
    }

    fn route_legacy_vga(
        _: &Ctx<'_, Self>,
        state: &State<S::Silicon>,
        root: &fstart_driver_amd::df::plan::RootBridgePlan,
    ) {
        state.route_legacy_vga::<S::Fabric>(root);
    }

    fn after_resources(
        _: &Ctx<'_, Self>,
        state: &mut State<S::Silicon>,
        _: &fstart_pci::PciEcam,
    ) -> Result<(), &'static str> {
        S::pci_post(&state.soc, &state.si)
    }

    fn ready_to_boot(
        _: &Ctx<'_, Self>,
        _: &mut State<S::Silicon>,
        _: &fstart_pci::PciEcam,
    ) -> Result<(), &'static str> {
        Ok(())
    }

    /// ReadyToBoot (SOC_DF §3.7, PSP_APOB §3.4, FCH_SP3 §2.3): the FCH late
    /// tasks, the DF's extended config off, PSP LockDFReg, and BootDone
    /// last, before the APs are parked.
    fn finalize(_: &Ctx<'_, Self>, state: &mut State<S::Silicon>) -> Result<(), &'static str> {
        step(0x80, "ReadyToBoot");
        steps::ready_to_boot(&state.soc, || S::fch_late(&state.soc, &state.si))
    }

    /// BootDone is the last command of [`Init::finalize`].
    fn boot_done(_: &Ctx<'_, Self>, _: &mut State<S::Silicon>) -> Result<(), &'static str> {
        Ok(())
    }
}

/// Emit the SP3 [`crate::flow::Soc`] impl for one SoC type whose steps
/// implement [`Steps`]. (One macro per type because a blanket impl would
/// overlap the die SoCs' impl in [`crate::noncar`].)
macro_rules! flow_soc {
    (($($generics:tt)*) $soc:ty, $silicon:ty) => {
        impl<$($generics)*> crate::flow::Soc for $soc {
            const TSEG_SIZE: u32 = crate::sp3::smm::TSEG_SIZE as u32;
            const PCIE: Option<fstart_pci::pcie::FabricPolicy> = <Self as crate::sp3::soc::Steps>::PCIE;
            type Flow = crate::sp3::soc::Flow;

            fn map(
                hw: &mut crate::sp3::soc::Hw,
                config: &mut crate::sp3::soc::Config,
                board: &crate::board::Facts,
                msr: &fstart_arch::x86::cpu::msr::NativeMsr,
                _: fstart_driver_amd::ccx::tsc::Tsc,
            ) -> Result<crate::flow::Mapped<Self>, &'static str> {
                crate::sp3::soc::map(hw, config, board, msr)
            }

            /// EINJ's scratch pages, selected with the live routing map.
            fn smm_memory(
                ctx: &crate::flow::Ctx<'_, Self>,
                state: &mut crate::sp3::soc::State<$silicon>,
            ) -> Result<crate::flow::Reserved, &'static str> {
                crate::sp3::soc::smm_memory(ctx.memory.e820, state)
            }

            fn install_smm(
                ctx: &crate::flow::Ctx<'_, Self>,
                state: &mut crate::sp3::soc::State<$silicon>,
                mp: &fstart_arch::x86::mp::MpHandle,
                flow: &crate::sp3::soc::Flow,
            ) -> Result<(), &'static str> {
                let usb = (
                    <Self as crate::sp3::soc::Steps>::usb_buses(&state.soc, &state.si)?,
                    <Self as crate::sp3::soc::Steps>::usb_bus_count(&state.soc),
                );
                crate::sp3::soc::install_smm(ctx.board, state, mp, flow, usb)
            }

            fn tables(
                ctx: &crate::flow::Ctx<'_, Self>,
                silicon: &mut crate::flow::Silicon<Self>,
                pci: &fstart_pci::PciEcam,
                flow: &crate::sp3::soc::Flow,
                smbios: &fstart_acpi::smbios::SmbiosIdentity<'_>,
                acpi: crate::acpi::Board,
            ) -> crate::flow::Tables {
                let numa = <Self as crate::sp3::soc::Steps>::numa(
                    &silicon.state.soc,
                    &silicon.state.si,
                );
                let nbios = <Self as crate::sp3::soc::Steps>::nbios(&silicon.state.si);
                crate::sp3::soc::tables(
                    ctx.board,
                    silicon,
                    (numa, &nbios),
                    pci,
                    flow,
                    smbios,
                    acpi,
                )
            }

            /// Writing the settings store takes every CPU in SMM.
            #[cfg(feature = "payload-uefi")]
            fn park(flow: &crate::sp3::soc::Flow) -> fstart_arch::x86::mp::Park {
                use fstart_arch::x86::mp::Park;
                flow.update.as_ref().map_or(Park::WaitForSipi, |_| Park::Halted)
            }

            fn launch(
                handoff: fstart_payload::Handoff<'_>,
                _: &crate::flow::Ctx<'_, Self>,
                state: &crate::sp3::soc::State<$silicon>,
                flow: &crate::sp3::soc::Flow,
                options: &fstart_options::Report,
            ) -> ! {
                crate::sp3::soc::launch(handoff, state, flow, options)
            }
        }

        impl<$($generics)*> crate::sp3::soc::Socket for $soc {}
    };
}

pub(crate) use flow_soc;
