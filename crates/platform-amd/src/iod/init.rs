// SPDX-License-Identifier: MIT OR Apache-2.0
//! The IOD SoCs' silicon steps for the SP3 flow glue
//! ([`crate::sp3::soc::Steps`]): the shared DF3/NBIO/SMU/DXIO/CCX sequences
//! of [`super::silicon`] with the die's `V`.
use super::silicon::Silicon;
use super::{Iod, Variant};
use crate::silicon::hw;
use crate::sp3::soc::{Engines, Steps, flow_soc};
use fstart_driver_amd::ccx::init::Threads;
use fstart_driver_amd::df::v3::Df3;
use fstart_driver_amd::nbio::Nbio;
use fstart_pci::pcie::FabricPolicy;

impl<V: Variant> Steps for Iod<V> {
    const NAME: &'static str = V::NAME;
    const UPDATES_SLOTS: bool = V::UPDATES_SLOTS;
    type Fabric = Df3;
    type Silicon = Silicon;
    const PCIE: Option<FabricPolicy> = Some(FabricPolicy::SERVER);

    fn df_init(soc: &mut crate::sp3::silicon::Ctx) -> Result<(), &'static str> {
        Silicon::df_init::<V>(soc)
    }

    fn nbio_early(soc: &mut crate::sp3::silicon::Ctx) -> Result<Silicon, &'static str> {
        Silicon::nbio_early::<V>(soc)
    }

    fn smu_init(soc: &mut crate::sp3::silicon::Ctx, si: &mut Silicon) -> Result<(), &'static str> {
        Silicon::smu_init::<V>(soc, si)
    }

    fn fch_secondaries(
        soc: &mut crate::sp3::silicon::Ctx,
        si: &Silicon,
    ) -> Result<(), &'static str> {
        Silicon::fch_secondaries::<V>(soc, si)
    }

    fn dxio<'a>(
        soc: &'a mut crate::sp3::silicon::Ctx,
        si: &'a Silicon,
        engines: &'a Engines,
    ) -> impl core::future::Future<Output = Result<(), &'static str>> + 'a {
        Silicon::dxio::<V>(soc, si, engines)
    }

    fn fch_env(soc: &crate::sp3::silicon::Ctx, si: &Silicon) -> Result<(), &'static str> {
        Silicon::fch_env::<V>(soc, si)
    }

    fn cpu_driver(
        soc: &mut crate::sp3::silicon::Ctx,
        si: &mut Silicon,
        microcode: Option<&'static [u8]>,
    ) -> Result<Threads, &'static str> {
        Silicon::cpu_driver::<V>(soc, si, microcode)
    }

    fn threads(si: &Silicon) -> u16 {
        Silicon::threads(si)
    }

    fn release_aps(soc: &crate::sp3::silicon::Ctx, si: &Silicon, aps: u16) -> Result<(), u32> {
        Silicon::release_aps::<V>(soc, si, aps)
    }

    fn use_sipi(soc: &crate::sp3::silicon::Ctx) -> bool {
        soc.socket.retained_locks
    }

    fn cpus_up(
        soc: &mut crate::sp3::silicon::Ctx,
        si: &mut Silicon,
        mp: &fstart_arch::x86::mp::MpHandle,
        apic_ids: &[u32],
    ) -> Result<(), &'static str> {
        Silicon::cpus_up::<V>(soc, si, mp, apic_ids)
    }

    fn pci_pre(soc: &mut crate::sp3::silicon::Ctx, si: &mut Silicon) -> Result<(), &'static str> {
        Silicon::pci_pre::<V>(soc, si)
    }

    fn pci_post(soc: &crate::sp3::silicon::Ctx, si: &Silicon) -> Result<(), &'static str> {
        Silicon::pci_post(soc, si)
    }

    fn fch_late(soc: &crate::sp3::silicon::Ctx, si: &Silicon) -> Result<(), &'static str> {
        Silicon::fch_late::<V>(soc, si)
    }

    fn usb_buses(soc: &crate::sp3::silicon::Ctx, si: &Silicon) -> Result<[u8; 8], &'static str> {
        Silicon::usb_buses(soc, si)
    }

    fn usb_bus_count(soc: &crate::sp3::silicon::Ctx) -> u8 {
        Silicon::usb_bus_count(soc)
    }

    fn numa(soc: &crate::sp3::silicon::Ctx, si: &Silicon) -> Option<crate::sp3::silicon::NumaPlan> {
        Silicon::numa::<V>(soc, si)
    }

    fn nbios(
        si: &Silicon,
    ) -> heapless::Vec<Nbio<hw::Pci>, { fstart_driver_amd::df::topology::MAX_ROOT_BRIDGES }> {
        si.nbios.clone()
    }
}

flow_soc!((V: Variant) Iod<V>, Silicon);
