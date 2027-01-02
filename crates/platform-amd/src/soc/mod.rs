// SPDX-License-Identifier: MIT OR Apache-2.0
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

#[derive(Clone, Copy)]
pub struct Memory<'a> {
    pub top_mem: u64,
    pub top_mem2: Option<u64>,
    pub apob: Option<&'a Apob<'static>>,
    pub tseg: u64,
    pub tseg_size: u32,
    pub e820: &'a E820State,
}

pub struct Ctx<'a, S: Init> {
    pub config: &'a S::Config,
    pub board: &'a crate::board::Facts,
    #[cfg(all(feature = "bundle", target_os = "none"))]
    pub boot: &'a crate::flow::Boot,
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

pub struct Entered<S: Init> {
    pub hw: S::Hw,
    pub clock: Option<Tsc>,
    pub pre_init: Result<(), &'static str>,
}

pub type Roots = heapless::Vec<PciRoot, MAX_PCI_ROOTS>;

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

#[derive(Debug, Clone, Copy)]
pub struct Fabric<'a> {
    pub segment: PciRootInfo,
    pub segments: u16,
    pub bridges: &'a [fstart_driver_amd::df::plan::RootBridgePlan],
}

impl Fabric<'_> {
    pub fn roots(&self) -> Option<Roots> {
        let mut roots = Roots::new();
        for rb in self.bridges {
            let root = fstart_driver_amd::df::root::planned_in(rb, &self.segment, self.segments)?;
            roots.push(root).ok()?;
        }
        Some(roots)
    }
}

pub const MAX_PCI_SEGMENTS: usize = 8;

pub type Segments = heapless::Vec<PciRootInfo, MAX_PCI_SEGMENTS>;

pub fn segments(first: PciRootInfo, count: u16) -> Segments {
    (0..count.clamp(1, MAX_PCI_SEGMENTS as u16))
        .filter_map(|s| fstart_driver_amd::df::root::segment(&first, first.segment.checked_add(s)?))
        .collect()
}

pub trait Init: Sized + 'static {
    const NAME: &'static str;

    type Config: 'static;
    type Identity: Copy;
    type Hw;
    type Lanes<'a>;
    type Runtime;
    type FchUp;
    type Trained;
    type Chipset;
    type Cpu: CpuDriver;
    type State;

    fn enter(config: &Self::Config, msr: &NativeMsr) -> Entered<Self>;
    fn identify(
        hw: &Self::Hw,
        config: &Self::Config,
        clock: Option<Tsc>,
    ) -> Result<Self::Identity, &'static str>;
    fn pci_segment(hw: &Self::Hw) -> PciRootInfo;
    fn pci_segments(hw: &Self::Hw) -> Segments {
        segments(Self::pci_segment(hw), 1)
    }
    fn psp(hw: &Self::Hw) -> psp::Variant;

    fn init_fch(ctx: &Ctx<'_, Self>) -> Result<Self::FchUp, &'static str>;
    fn train_dxio<'a, 'b>(
        ctx: &'a Ctx<'a, Self>,
        fch_up: Self::FchUp,
        lanes: Self::Lanes<'b>,
    ) -> impl core::future::Future<Output = Result<Self::Trained, &'static str>> + use<'a, 'b, Self>;
    fn init_chipset(
        ctx: &Ctx<'_, Self>,
        trained: Self::Trained,
        runtime: Self::Runtime,
    ) -> Result<Self::Chipset, &'static str>;

    fn cpu_driver(
        ctx: &Ctx<'_, Self>,
        chipset: &mut Self::Chipset,
        microcode: Option<&'static [u8]>,
    ) -> Result<Self::Cpu, &'static str>;
    fn threads(ctx: &Ctx<'_, Self>, chipset: &Self::Chipset) -> Result<u16, &'static str>;
    fn x2apic(_ctx: &Ctx<'_, Self>, _chipset: &Self::Chipset) -> bool {
        false
    }
    fn release_aps(ctx: &Ctx<'_, Self>, chipset: &Self::Chipset, aps: u16) -> Result<(), u32>;
    fn use_sipi_ap_launch(_ctx: &Ctx<'_, Self>, _chipset: &Self::Chipset) -> bool {
        false
    }
    fn cpu_errors(cpu: &Self::Cpu) -> u32;
    fn cpus_up(
        ctx: &Ctx<'_, Self>,
        chipset: Self::Chipset,
        mp: &fstart_arch::x86::mp::MpHandle,
        apic_ids: &[u32],
    ) -> Result<Self::State, &'static str>;

    fn before_enumeration(
        _ctx: &Ctx<'_, Self>,
        _state: &mut Self::State,
    ) -> Result<(), &'static str> {
        Ok(())
    }
    fn fabric<'a>(ctx: &Ctx<'_, Self>, state: &'a Self::State) -> Fabric<'a>;
    fn display_port(
        _ctx: &Ctx<'_, Self>,
        _state: &Self::State,
        _pci: &PciEcam,
    ) -> Option<fstart_pci::PciAddress> {
        None
    }
    fn route_legacy_vga(
        ctx: &Ctx<'_, Self>,
        state: &Self::State,
        root: &fstart_driver_amd::df::plan::RootBridgePlan,
    );
    fn after_resources(
        ctx: &Ctx<'_, Self>,
        state: &mut Self::State,
        pci: &fstart_pci::PciEcam,
    ) -> Result<(), &'static str>;
    fn ready_to_boot(
        ctx: &Ctx<'_, Self>,
        state: &mut Self::State,
        pci: &PciEcam,
    ) -> Result<(), &'static str>;
    fn end_of_post(_ctx: &Ctx<'_, Self>, _state: &mut Self::State) {}
    fn finalize(ctx: &Ctx<'_, Self>, state: &mut Self::State) -> Result<(), &'static str>;
    fn boot_done(ctx: &Ctx<'_, Self>, state: &mut Self::State) -> Result<(), &'static str>;
}

pub trait DieInit: Init<Hw = Hw<Self>> + Soc {
    type Smm: Copy;
    const SMM_BASE_LOCK: bool = false;
    fn smi(ctx: &Ctx<'_, Self>, state: &Self::State) -> fstart_driver_amd::fch::smi::Config;
    fn smm(state: &Self::State) -> Result<Self::Smm, &'static str>;
    fn smm_installed(
        ctx: &Ctx<'_, Self>,
        state: &mut Self::State,
        tseg: &InstalledTseg,
        smm: &Self::Smm,
    ) -> Result<(), &'static str>;
}

pub struct Hw<S: Soc> {
    pub fch: Native<Tsc>,
    pub dies: heapless::Vec<Die<S, GlobalEcam>, 8>,
}

impl<S: Soc> Hw<S> {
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

    pub fn gpio(&self) -> Gpio<Mmio> {
        Gpio::new(*self.fch.acpi(), S::GPIO_BANK)
    }

    pub fn threads(&self) -> Result<u16, &'static str> {
        fstart_driver_amd::smu::threads::thread_count(
            &self.dies,
            fstart_driver_amd::smu::threads::Policy::DEFAULT,
        )
        .map(|threads| threads as u16)
        .map_err(|_| "CPU topology")
    }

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
