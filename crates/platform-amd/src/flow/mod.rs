// SPDX-License-Identifier: MIT OR Apache-2.0
#[cfg(all(feature = "bundle", target_os = "none"))]
mod boot;
#[cfg(all(feature = "bundle", target_os = "none"))]
pub use boot::{Boot, View, Writer};
#[cfg(all(feature = "bundle", target_os = "none"))]
mod stage;
#[cfg(all(feature = "bundle", target_os = "none"))]
pub use stage::{
    Chipset, Console, Cpus, Early, Enumerated, FchUp, Published, Ready, Stage, Trained, enter, fail,
};
#[cfg(all(feature = "bundle", target_os = "none"))]
mod start;
#[cfg(all(feature = "bundle", target_os = "none"))]
pub use start::{Cpu, Identified, start};

use crate::soc::Init;
pub use crate::soc::{Ctx, Memory};
use fstart_core::services::memory_detect::E820State;
use fstart_driver_amd::apob::Apob;

#[cfg(all(feature = "bundle", target_os = "none", feature = "payload-uefi-basic"))]
pub type Peripherals = alloc::vec::Vec<fstart_payload::crabefi::peripheral::Peripheral>;

pub type Devices = heapless::Vec<fstart_core::acpi::AcpiGenericDevice, 16>;

pub type Reserved = heapless::Vec<core::ops::Range<u64>, 4>;

pub struct Mapped<S: Soc> {
    pub top_mem: u64,
    pub top_mem2: Option<u64>,
    pub apob: Option<Apob<'static>>,
    pub tseg: u64,
    pub e820: E820State,
    pub nvram: Option<&'static [u8]>,
    pub options: fstart_options::Report,
    pub flow: S::Flow,
}

pub trait Soc: Init {
    const TSEG_SIZE: u32;
    const PCIE: Option<fstart_pci::pcie::FabricPolicy> = None;
    fn link_power(
        _state: &Self::State,
        _port: fstart_pci::PciAddress,
    ) -> fstart_pci::pcie::LinkPower {
        fstart_pci::pcie::LinkPower::KEEP
    }
    type Flow;

    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn flash(config: &Self::Config, board: &crate::board::Facts) -> Result<View, &'static str>;
    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn map(
        hw: &mut Self::Hw,
        config: &mut Self::Config,
        board: &crate::board::Facts,
        msr: &fstart_arch::x86::cpu::msr::NativeMsr,
        boot: &Boot,
    ) -> Result<Mapped<Self>, &'static str>;
    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn smm_memory(
        _ctx: &Ctx<'_, Self>,
        _state: &mut Self::State,
    ) -> Result<Reserved, &'static str> {
        Ok(Reserved::new())
    }
    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn install_smm(
        ctx: &Ctx<'_, Self>,
        state: &mut Self::State,
        mp: &fstart_arch::x86::mp::MpHandle,
        flow: &Self::Flow,
    ) -> Result<(), &'static str>;
    fn acpi_devices(
        _config: &Self::Config,
        _state: &Self::State,
    ) -> Result<(Devices, alloc::vec::Vec<u8>), &'static str> {
        Ok((Devices::new(), alloc::vec::Vec::new()))
    }
    fn init_display(
        _silicon: &mut Silicon<Self>,
        _ctx: &Ctx<'_, Self>,
        _pci: &fstart_pci::PciEcam,
    ) -> Result<(), &'static str> {
        Ok(())
    }
    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn tables(
        ctx: &Ctx<'_, Self>,
        silicon: &mut Silicon<Self>,
        pci: &fstart_pci::PciEcam,
        flow: &Self::Flow,
        smbios: &crate::acpi::SmbiosIdentity<'_>,
        acpi: crate::acpi::Board,
    ) -> Tables;
    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn map_payload_ram(
        _e820: &E820State,
        _pci: &fstart_pci::PciEcam,
    ) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }

    #[cfg(all(feature = "bundle", target_os = "none", feature = "payload-uefi-basic"))]
    fn peripherals(_ctx: &Ctx<'_, Self>, _config: &Self::Config) -> Peripherals {
        Peripherals::new()
    }
    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn prepare_payload(
        handoff: &mut fstart_payload::Handoff<'_>,
        ctx: &Ctx<'_, Self>,
        state: &Self::State,
        flow: &Self::Flow,
        options: &fstart_options::Report,
    ) -> Option<Writer>;
}

pub struct Tables {
    pub rsdp: Option<u64>,
    pub smbios: Option<u64>,
    pub s5: fstart_core::description::AcpiSleepControl,
}

pub struct Silicon<S: Soc> {
    pub cpus: crate::mp::Cpus,
    pub devices: Devices,
    pub aml: alloc::vec::Vec<u8>,
    pub tables: alloc::vec::Vec<alloc::vec::Vec<u8>>,
    pub framebuffer: Option<fstart_core::services::FramebufferInfo>,
    pub legacy_vga: Option<fstart_pci::PciAddress>,
    pub state: S::State,
}
