// SPDX-License-Identifier: MIT OR Apache-2.0
//! What makes a SoC. A SoC is a list of IP versions of the driver's IP
//! blocks and the constants they differ in, which the SoC's module of this
//! crate names ([`fstart_driver_amd::soc::Soc`] is what the blocks need of
//! it):
//!
//! | IP | [`crate::picasso`] | [`crate::zeppelin`] | [`crate::naples`] | [`crate::rome`] | [`crate::milan`] |
//! |----|----|----|----|----|----|
//! | CCX | `ccx::rv` | `ccx::zp` | `ccx::init`, `tables::zp` | `tables::ssp` | `tables::gn` |
//! | DF | `df::rv` | `df::zp` | `df::zp` | `df::ssp` | `df::gn` |
//! | NBIO | `nbio::rv` | `nbio::zp` | `nbio::zp` | `nbio::ssp` | `nbio::ssp` |
//! | DXIO | `dxio::rv` | `dxio::zp` | `dxio::zp::sequence` | `dxio::ssp` | `dxio::ssp` |
//! | SMU | `smu::v10` | `smu::v9` | `smu::v9` | `smu::v11` | `smu::v11` |
//! | FCH | `fch::sandstone` | `fch::taishan` | `fch::taishan`, `fch::tasks` | `fch::huashan` | `fch::huashan` |
//!
//! PSP and APOB are common; Picasso adds the ACP.
//!
//! A SoC also says in which order its blocks are brought up, and what of
//! that a platform's boot flow has to wait for: [`Init`], the steps the flow
//! calls. The flow itself (console, memory map, MP, SMM, PCI, tables,
//! payload) is the platform's and the same for every SoC.
use fstart_arch::x86::{
    cpu::{amd::smm::InstalledTseg, msr::NativeMsr},
    ioapic::IoApic,
    mp::CpuDriver,
};
use fstart_core::{description::PciRootInfo, services::memory_detect::E820State};
use fstart_driver_amd::{
    apob::Apob,
    ccx::tsc::Tsc,
    df::Die,
    fch::{FchHw, Native, gpio::Gpio},
    psp,
    window::Mmio,
};
use fstart_pci::{MAX_PCI_ROOTS, PciEcam, PciRoot, ecam::GlobalEcam};

#[cfg(test)]
mod silicon_tests;

pub use fstart_driver_amd::soc::Soc;

/// DRAM as the PSP left it: the CPU's TOP_MEM/TOM2 and the APOB's map.
#[derive(Clone, Copy)]
pub struct Memory<'a> {
    pub top_mem: u64,
    pub top_mem2: Option<u64>,
    pub apob: Option<&'a Apob<'static>>,
    /// TSEG, at the top of the DRAM below 4 GiB.
    pub tseg: u64,
    pub tseg_size: u32,
    /// The e820 map for the payload.
    pub e820: &'a E820State,
}

/// What the steps of [`Init`] work on: the board's configuration, what
/// [`Init::identify`] found, the SoC's register handles, the BSP's MSRs,
/// the clock and the memory map.
pub struct Ctx<'a, S: Init> {
    pub config: &'a S::Config,
    /// What the flow's services read of the board.
    pub board: &'a crate::board::Facts,
    pub identity: S::Identity,
    pub hw: &'a S::Hw,
    pub msr: &'a NativeMsr,
    pub clock: Tsc,
    pub memory: Memory<'a>,
}
impl<S: Init> Clone for Ctx<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<S: Init> Copy for Ctx<'_, S> {}

/// What [`Init::enter`] leaves: the handles, the clock if the TSC frequency
/// is known, and whether the FCH setup for the console succeeded (a
/// failure is reported once there is a console).
pub struct Entered<S: Init> {
    pub hw: S::Hw,
    pub clock: Option<Tsc>,
    pub pre_init: Result<(), &'static str>,
}

/// The root bridges of a SoC, for one PCI allocator.
pub type Roots = heapless::Vec<PciRoot, MAX_PCI_ROOTS>;

/// The bridge of the first PCIe port of `ports` (what a board's lanes
/// attach, with the bridge of each, [`crate::smbios::System::ports`]) with
/// an onboard display on it: [`Init::display_port`].
pub fn display_port(
    ports: &[(
        Option<fstart_pci::PciAddress>,
        u8,
        &fstart_core::smbios::Attached<'_>,
    )],
) -> Option<fstart_pci::PciAddress> {
    use fstart_core::smbios::{Attached, OnboardDevice, OnboardType};
    ports
        .iter()
        .find_map(|&(bridge, _, attached)| match attached {
            Attached::Onboard(OnboardDevice {
                kind: OnboardType::Video,
                ..
            }) => bridge,
            _ => None,
        })
}

/// The fabric as the flow's services see it, for every SoC: the PCI
/// segment and the root bridges of the DF plan, the one the silicon init
/// programmed or, on Picasso, the one of the routes its ABL programmed.
#[derive(Debug, Clone, Copy)]
pub struct Fabric<'a> {
    /// The first PCI segment of the ECAM window.
    pub segment: PciRootInfo,
    /// The segments of the window, 256 MiB each after the first
    /// ([`fstart_driver_amd::df::root::segment`]); 1 on every SoC but one
    /// whose bus maps use more (SP7).
    pub segments: u16,
    pub bridges: &'a [fstart_driver_amd::df::plan::RootBridgePlan],
}

impl Fabric<'_> {
    /// The root bridges as PCI roots: what the fabric routes to each and
    /// what that is for. The allocator and the tables both take them from
    /// here. `None` if one does not describe, or there are more than one
    /// allocator owns ([`MAX_PCI_ROOTS`]).
    pub fn roots(&self) -> Option<Roots> {
        let mut roots = Roots::new();
        for rb in self.bridges {
            let root = fstart_driver_amd::df::root::planned_in(rb, &self.segment, self.segments)?;
            roots.push(root).ok()?;
        }
        Some(roots)
    }
}

/// Most PCI segments a SoC hands on ([`Init::pci_segments`]).
pub const MAX_PCI_SEGMENTS: usize = 8;

/// The PCI segments of a SoC's ECAM window.
pub type Segments = heapless::Vec<PciRootInfo, MAX_PCI_SEGMENTS>;

/// The `count` segments of an ECAM window whose first is `first`
/// ([`fstart_driver_amd::df::root::segment`]).
pub fn segments(first: PciRootInfo, count: u16) -> Segments {
    (0..count.clamp(1, MAX_PCI_SEGMENTS as u16))
        .filter_map(|s| fstart_driver_amd::df::root::segment(&first, first.segment.checked_add(s)?))
        .collect()
}

/// The cold init of a SoC's silicon: the steps a platform's boot flow
/// calls on the BSP, each once and in the order they are declared in. The
/// flow owns the console, the memory map, the MP engine, the SMM
/// installation, PCI enumeration, the tables and the payload; a SoC says
/// what its silicon needs at each point of that flow and in which order it
/// programs its IP blocks there. Its register handles are its own
/// ([`Init::Hw`]), and so is what a step leaves for the next.
///
/// A step that fails returns its name; the flow logs it and halts.
pub trait Init: Sized + 'static {
    /// The log prefix.
    const NAME: &'static str;

    /// A board's configuration of the SoC, by IP block.
    type Config: 'static;
    /// What [`Init::identify`] found.
    type Identity: Copy;
    /// The register handles of the SoC.
    type Hw;
    /// What a board decides at run time for [`Init::train_dxio`] and
    /// [`Init::init_chipset`], `()` if nothing.
    type Lanes<'a>;
    type Runtime;
    /// What each step leaves for the next.
    type FchUp;
    type Trained;
    type Chipset;
    /// The CPU driver of the MP engine: the CCX init of every thread.
    type Cpu: CpuDriver;
    /// What the silicon init leaves for the steps after MP.
    type State;

    /// Right after the reset vector: ECAM, the handles and the FCH setup
    /// the board's console needs.
    fn enter(config: &Self::Config, msr: &NativeMsr) -> Entered<Self>;
    /// After the console: identify the CPU and finish the early FCH setup.
    fn identify(
        hw: &Self::Hw,
        config: &Self::Config,
        clock: Option<Tsc>,
    ) -> Result<Self::Identity, &'static str>;
    /// The PCI segment ECAM decodes: what the allocator, MCFG, the DSDT
    /// and the payload see. The first of [`Init::pci_segments`].
    fn pci_segment(hw: &Self::Hw) -> PciRootInfo;
    /// Every PCI segment ECAM decodes (MCFG, the payload): the one of
    /// [`Init::pci_segment`] unless the SoC's window has more.
    fn pci_segments(hw: &Self::Hw) -> Segments {
        segments(Self::pci_segment(hw), 1)
    }
    /// The PSP: its mailbox rules and APOB format.
    fn psp(hw: &Self::Hw) -> psp::Variant;

    /// With the memory map: up to the FCH's buses, which the board's
    /// devices on them wait for.
    fn init_fch(ctx: &Ctx<'_, Self>) -> Result<Self::FchUp, &'static str>;
    /// Up to the trained links of the board's `lanes`, yielding cooperatively
    /// during SMU/MPIO waits so board tasks can overlap with link training.
    fn train_dxio<'a, 'b>(
        ctx: &'a Ctx<'a, Self>,
        fch_up: Self::FchUp,
        lanes: Self::Lanes<'b>,
    ) -> impl core::future::Future<Output = Result<Self::Trained, &'static str>> + use<'a, 'b, Self>;
    /// The rest of the silicon init before MP.
    fn init_chipset(
        ctx: &Ctx<'_, Self>,
        trained: Self::Trained,
        runtime: Self::Runtime,
    ) -> Result<Self::Chipset, &'static str>;

    /// On the BSP, before the APs are released: its own CCX init and the
    /// driver every thread runs, with the patches of `microcode`.
    fn cpu_driver(
        ctx: &Ctx<'_, Self>,
        chipset: &mut Self::Chipset,
        microcode: Option<&'static [u8]>,
    ) -> Result<Self::Cpu, &'static str>;
    /// The threads MP init brings up, the BSP included.
    fn threads(ctx: &Ctx<'_, Self>, chipset: &Self::Chipset) -> Result<u16, &'static str>;
    /// Whether every CPU runs its LAPIC in x2APIC mode: needed when a
    /// thread's APIC ID is above 254.
    fn x2apic(_ctx: &Ctx<'_, Self>, _chipset: &Self::Chipset) -> bool {
        false
    }
    /// Release `aps` APs into the reset vector, which the flow routed to
    /// the MP engine. The error is for the MP engine's log.
    fn release_aps(ctx: &Ctx<'_, Self>, chipset: &Self::Chipset, aps: u16) -> Result<(), u32>;
    /// Whether APs are already out of cold reset (e.g. after a CPU-only
    /// retaining reset) and should be woken with LAPIC INIT-SIPI-SIPI.
    fn use_sipi_ap_launch(_ctx: &Ctx<'_, Self>, _chipset: &Self::Chipset) -> bool {
        false
    }
    /// Threads whose CCX init or microcode load failed.
    fn cpu_errors(cpu: &Self::Cpu) -> u32;
    /// Every thread ran its CCX init; `apic_ids` are theirs, the BSP's
    /// first.
    fn cpus_up(
        ctx: &Ctx<'_, Self>,
        chipset: Self::Chipset,
        mp: &fstart_arch::x86::mp::MpHandle,
        apic_ids: &[u32],
    ) -> Result<Self::State, &'static str>;

    /// PCI enumeration is next.
    fn before_enumeration(
        _ctx: &Ctx<'_, Self>,
        _state: &mut Self::State,
    ) -> Result<(), &'static str> {
        Ok(())
    }
    /// The fabric once the silicon init is done.
    fn fabric<'a>(ctx: &Ctx<'_, Self>, state: &'a Self::State) -> Fabric<'a>;
    /// The bridge of the SoC's own display (an APU's GPU) or of the port
    /// the board's lanes attach its onboard display to: the legacy VGA
    /// display is the one behind it. `None`: the first VGA-compatible
    /// display `pci` found is ([`crate::flow`]).
    fn display_port(
        _ctx: &Ctx<'_, Self>,
        _state: &Self::State,
        _pci: &PciEcam,
    ) -> Option<fstart_pci::PciAddress> {
        None
    }
    /// Route the legacy VGA ranges (0xA0000–0xBFFFF, the VGA ports) to
    /// `root`, the root bridge of [`Init::fabric`] the legacy VGA display is
    /// behind (the primary without one).
    fn route_legacy_vga(
        ctx: &Ctx<'_, Self>,
        state: &Self::State,
        root: &fstart_driver_amd::df::plan::RootBridgePlan,
    );
    /// After the PCI resource allocation.
    fn after_resources(
        ctx: &Ctx<'_, Self>,
        state: &mut Self::State,
        pci: &fstart_pci::PciEcam,
    ) -> Result<(), &'static str>;
    /// Ready to boot, before the tables: the devices `pci` enumerated are
    /// where they stay.
    fn ready_to_boot(
        ctx: &Ctx<'_, Self>,
        state: &mut Self::State,
        pci: &PciEcam,
    ) -> Result<(), &'static str>;
    /// The last step before the tables, after the board's own
    /// ready-to-boot work.
    fn end_of_post(_ctx: &Ctx<'_, Self>, _state: &mut Self::State) {}
    /// After the last fabric write: lock what the OS must not change. A
    /// failure halts.
    fn finalize(ctx: &Ctx<'_, Self>, state: &mut Self::State) -> Result<(), &'static str>;
    /// Right before the payload, the APs parked: the PSP's BootDone. A
    /// SoC whose payload must not run without it returns the failure.
    fn boot_done(ctx: &Ctx<'_, Self>, state: &mut Self::State) -> Result<(), &'static str>;
}

/// What the SMM installation of a SoC made of dies ([`Hw`]) needs: the
/// FCH's SMI setup, and the PSP's SMM info through die 0's mailbox
/// afterwards.
pub trait DieInit: Init<Hw = Hw<Self>> + Soc {
    /// The SoC's own part of the handler's configuration
    /// ([`crate::smm::SmmConfig::soc`]).
    type Smm: Copy;
    /// The cores can lock SMM_BASE ([`crate::tseg::lock_bases`]).
    const SMM_BASE_LOCK: bool = false;
    /// The FCH's SMI setup.
    fn smi(ctx: &Ctx<'_, Self>, state: &Self::State) -> fstart_driver_amd::fch::smi::Config;
    /// [`Self::Smm`], before the installation.
    fn smm(ctx: &Ctx<'_, Self>, state: &Self::State) -> Result<Self::Smm, &'static str>;
    /// SMM is installed and locked in `tseg`, the handler with `smm`: the
    /// PSP gets its SMM info.
    fn smm_installed(
        ctx: &Ctx<'_, Self>,
        state: &mut Self::State,
        tseg: &InstalledTseg,
        smm: &Self::Smm,
    ) -> Result<(), &'static str>;
}

/// The register handles of a SoC whose dies each have a Data Fabric node
/// with one root complex ([`Die`]): Picasso, Zeppelin.
pub struct Hw<S: Soc> {
    /// Die 0's FCH.
    pub fch: Native<Tsc>,
    /// The dies, die 0 first.
    pub dies: heapless::Vec<Die<S, GlobalEcam>, 8>,
}

impl<S: Soc> Hw<S> {
    /// ECAM at `ecam` with `buses` buses first, everything else uses it;
    /// then the ACPI MMIO, the clock and the SoC's FCH setup for the
    /// console, `pre_init`.
    pub fn enter<I: Init<Hw = Self>>(
        msr: &NativeMsr,
        ecam: u64,
        buses: u16,
        pre_init: impl FnOnce(&Native<Tsc>, Option<Tsc>) -> Result<(), &'static str>,
    ) -> Entered<I> {
        fstart_driver_amd::fch::post_native(0x30);
        fstart_driver_amd::ccx::msr::enable_ecam(msr, ecam, buses);
        fstart_pci::ecam::init(ecam as usize);
        // SAFETY: exclusive FCH programming before the console.
        unsafe { fstart_driver_amd::fch::acpimmio::enable_acpimmio() };
        let clock = Tsc::measured(msr);
        // SAFETY: BSP only, single-threaded cold boot; the ACPI MMIO and the
        // ECAM are decoded.
        let fch = unsafe { Native::new(Tsc::native(msr)) };
        let pre_init = pre_init(&fch, clock);
        // SAFETY: BSP-only silicon init serializes all die register accesses.
        let dies = unsafe { fstart_driver_amd::df::dies(GlobalEcam) }.collect();
        Entered {
            hw: Self { fch, dies },
            clock,
            pre_init,
        }
    }

    /// The GPIO pads of die 0.
    pub fn gpio(&self) -> Gpio<Mmio> {
        Gpio::new(*self.fch.acpi(), S::GPIO_BANK)
    }

    /// The threads the SMU releases, the BSP included.
    pub fn threads(&self) -> Result<u16, &'static str> {
        fstart_driver_amd::smu::threads::thread_count(
            &self.dies,
            fstart_driver_amd::smu::threads::Policy::DEFAULT,
        )
        .map(|threads| threads as u16)
        .map_err(|_| "CPU topology")
    }

    /// The SMU releases `aps` APs.
    pub fn release_aps(&self, aps: u16, clock: Tsc) -> Result<(), u32> {
        use fstart_driver_amd::smu::threads::{self, Policy};
        // SAFETY: the flow routed the reset vector to the MP engine.
        unsafe {
            threads::launch(&self.dies, Policy::DEFAULT, usize::from(aps), &mut {
                clock
            })
        }
        .map_err(|error| {
            if let threads::Error::ApCount { started, requested } = error {
                fstart_log::error!("smu: started {} of {} APs", started, requested);
            }
            1
        })
    }

    /// The FCH's IOAPIC (GSI 0-23, ID 0) in virtual-wire mode to the BSP
    /// `bsp_apic`, then one per die's NBIO at `ioapic(die)` (ID 1 + die),
    /// all masked.
    pub fn init_ioapics(&self, bsp_apic: u8, ioapic: impl Fn(u8) -> u32) {
        fstart_driver_amd::fch::acpimmio::enable_hpet_ioapic(self.fch.acpi());
        // SAFETY: decoded IOAPIC MMIO, BSP only.
        let fch_ioapic = unsafe { IoApic::new(fstart_driver_amd::fch::IOAPIC as usize) };
        fch_ioapic.setup_gsi0(0, bsp_apic);
        for die in &self.dies {
            // SAFETY: as above, mapped by the silicon init.
            let nbio = unsafe { IoApic::new(ioapic(die.index()) as usize) };
            nbio.set_id(1 + die.index());
            nbio.mask_all();
        }
    }
}
