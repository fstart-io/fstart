// SPDX-License-Identifier: MIT OR Apache-2.0
//! Naples' silicon steps for the SP3 flow glue
//! ([`crate::sp3::soc::Steps`]): the DF2, per-die NBIO, SMU V9, DXIO and
//! Taishan sequences of [`super::silicon`].
use super::Naples;
use super::silicon::Silicon;
use crate::sp3::silicon::hw;
use crate::sp3::soc::{Engines, Steps, flow_soc};
use fstart_driver_amd::ccx::init::Threads;
use fstart_driver_amd::df::v2::Df2;
use fstart_driver_amd::nbio::Nbio;

impl Steps for Naples {
    const NAME: &'static str = "naples";
    type Fabric = Df2;
    type Silicon = Silicon;

    fn df_init(soc: &mut crate::sp3::silicon::Ctx) -> Result<(), &'static str> {
        Silicon::df_init(soc)
    }

    fn nbio_early(soc: &mut crate::sp3::silicon::Ctx) -> Result<Silicon, &'static str> {
        Silicon::nbio_early(soc)
    }

    fn smu_init(soc: &mut crate::sp3::silicon::Ctx, si: &mut Silicon) -> Result<(), &'static str> {
        Silicon::smu_init(soc, si)
    }

    fn fch_secondaries(
        soc: &mut crate::sp3::silicon::Ctx,
        si: &Silicon,
    ) -> Result<(), &'static str> {
        Silicon::fch_secondaries(soc, si)
    }

    fn dxio<'a>(
        soc: &'a mut crate::sp3::silicon::Ctx,
        si: &'a Silicon,
        engines: &'a Engines,
    ) -> impl core::future::Future<Output = Result<(), &'static str>> + 'a {
        Silicon::dxio(soc, si, engines)
    }

    fn fch_env(soc: &crate::sp3::silicon::Ctx, si: &Silicon) -> Result<(), &'static str> {
        Silicon::fch_env(soc, si)
    }

    fn cpu_driver(
        soc: &mut crate::sp3::silicon::Ctx,
        si: &mut Silicon,
        microcode: Option<&'static [u8]>,
    ) -> Result<Threads, &'static str> {
        Silicon::cpu_driver(soc, si, microcode)
    }

    fn threads(si: &Silicon) -> u16 {
        Silicon::threads(si)
    }

    fn release_aps(soc: &crate::sp3::silicon::Ctx, si: &Silicon, aps: u16) -> Result<(), u32> {
        Silicon::release_aps(soc, si, aps)
    }

    fn cpus_up(
        soc: &mut crate::sp3::silicon::Ctx,
        si: &mut Silicon,
        mp: &fstart_arch::x86::mp::MpHandle,
        apic_ids: &[u32],
    ) -> Result<(), &'static str> {
        Silicon::cpus_up(soc, si, mp, apic_ids)
    }

    fn pci_pre(soc: &mut crate::sp3::silicon::Ctx, si: &mut Silicon) -> Result<(), &'static str> {
        Silicon::pci_pre(soc, si)
    }

    fn pci_post(soc: &crate::sp3::silicon::Ctx, si: &Silicon) -> Result<(), &'static str> {
        Silicon::pci_post(soc, si)
    }

    fn fch_late(soc: &crate::sp3::silicon::Ctx, si: &Silicon) -> Result<(), &'static str> {
        Silicon::fch_late(soc, si)
    }

    fn usb_buses(soc: &crate::sp3::silicon::Ctx, si: &Silicon) -> Result<[u8; 8], &'static str> {
        Silicon::usb_buses(soc, si)
    }

    fn usb_bus_count(soc: &crate::sp3::silicon::Ctx) -> u8 {
        Silicon::usb_bus_count(soc)
    }

    fn numa(soc: &crate::sp3::silicon::Ctx, si: &Silicon) -> Option<crate::sp3::silicon::NumaPlan> {
        Silicon::numa(soc, si)
    }

    fn nbios(
        si: &Silicon,
    ) -> heapless::Vec<Nbio<hw::Pci>, { fstart_driver_amd::df::topology::MAX_ROOT_BRIDGES }> {
        si.nbios.clone()
    }
}

flow_soc!(() Naples, Silicon);
