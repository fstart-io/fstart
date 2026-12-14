// SPDX-License-Identifier: MIT OR Apache-2.0
//! The SoC on the flow: its silicon steps at the flow's phases and the
//! socket's services.
use super::silicon::Silicon;
use super::{Iod, State, Variant};
use crate::flow::{Ctx, Mapped, Reserved, Silicon as Up, Tables};
use crate::soc::{Entered, Fabric, Init};
use crate::sp3::flow::step;
use crate::sp3::silicon::{Identity, steps};
use crate::sp3::soc as sp3;
use fstart_arch::x86::cpu::msr::NativeMsr;
use fstart_arch::x86::mp::MpHandle;
use fstart_core::description::PciRootInfo;
use fstart_driver_amd::ccx::tsc::Tsc;
use fstart_driver_amd::ccx::{init::Threads, mp::Fam17hCpu};
use fstart_driver_amd::df::plan::RootBridgePlan;
use fstart_driver_amd::df::v3::Df3;
use fstart_driver_amd::psp;
use fstart_pci::{PciAddress, PciEcam};

impl<V: Variant> Init for Iod<V> {
    const NAME: &'static str = V::NAME;

    type Config = sp3::Config;
    type Identity = Identity;
    type Hw = sp3::Hw;
    /// The DXIO engines of the board's lanes.
    type Lanes<'a> = &'a sp3::Engines;
    type Runtime = ();
    type FchUp = State;
    type Trained = State;
    type Chipset = State;
    type Cpu = Fam17hCpu<Self, Threads>;
    type State = State;

    /// ECAM, then the reset tasks of socket 0's FCH.
    fn enter(config: &sp3::Config, _: &NativeMsr) -> Entered<Self> {
        sp3::enter(config)
    }

    fn identify(hw: &sp3::Hw, _: &sp3::Config, _: Option<Tsc>) -> Result<Identity, &'static str> {
        sp3::check_identity(hw)
    }

    fn pci_segment(hw: &sp3::Hw) -> PciRootInfo {
        hw.pci_root
    }

    fn psp(hw: &sp3::Hw) -> psp::Variant {
        hw.identity.silicon().into()
    }

    /// The fabric, NBIO, the SMU and the secondary FCHs: everything up to
    /// DXIO. The board reads its detect pads and programs its GPIO table
    /// next.
    fn init_fch(ctx: &Ctx<'_, Self>) -> Result<State, &'static str> {
        let mut soc = sp3::fabric::<Df3, Self>(ctx)?;
        step(0x21, "DF init");
        Silicon::df_init::<V>(&mut soc)?;
        step(0x30, "NBIO early");
        let mut si = Silicon::nbio_early::<V>(&mut soc)?;
        step(0x31, "SMU");
        Silicon::smu_init::<V>(&mut soc, &mut si)?;
        step(0x32, "FCH secondaries, USB");
        Silicon::fch_secondaries::<V>(&mut soc, &si)?;
        Ok(State::new(soc, si))
    }

    async fn train_dxio<'a, 'b>(
        _: &'a Ctx<'a, Self>,
        mut state: State,
        engines: Self::Lanes<'b>,
    ) -> Result<State, &'static str> {
        step(0x38, "DXIO");
        Silicon::dxio::<V>(&mut state.soc, &state.si, engines).await?;
        Ok(state)
    }

    fn init_chipset(_: &Ctx<'_, Self>, state: State, (): ()) -> Result<State, &'static str> {
        step(0x40, "FCH env");
        steps::fch_env(&state.soc);
        Silicon::fch_env::<V>(&state.soc, &state.si)?;
        Ok(state)
    }

    fn cpu_driver(
        _: &Ctx<'_, Self>,
        state: &mut State,
        microcode: Option<&'static [u8]>,
    ) -> Result<Self::Cpu, &'static str> {
        step(0x50, "MP and CCX");
        let threads = Silicon::cpu_driver::<V>(&mut state.soc, &mut state.si, microcode)?;
        Ok(Fam17hCpu::multi_socket(
            Self::NAME,
            threads,
            fstart_driver_amd::ccx::init::thread_init,
        ))
    }

    fn threads(_: &Ctx<'_, Self>, state: &State) -> Result<u16, &'static str> {
        Ok(Silicon::threads(&state.si))
    }

    fn release_aps(_: &Ctx<'_, Self>, state: &State, aps: u16) -> Result<(), u32> {
        Silicon::release_aps::<V>(&state.soc, &state.si, aps)
    }

    fn use_sipi_ap_launch(_: &Ctx<'_, Self>, state: &State) -> bool {
        state.soc.retained_locks
    }

    fn cpu_errors(cpu: &Self::Cpu) -> u32 {
        cpu.errors()
    }

    fn cpus_up(
        _: &Ctx<'_, Self>,
        mut state: State,
        mp: &MpHandle,
        apic_ids: &[u32],
    ) -> Result<State, &'static str> {
        Silicon::cpus_up::<V>(&mut state.soc, &mut state.si, mp, apic_ids)?;
        Ok(state)
    }

    fn before_enumeration(_: &Ctx<'_, Self>, state: &mut State) -> Result<(), &'static str> {
        step(0x60, "PCI enumeration");
        Silicon::pci_pre::<V>(&mut state.soc, &mut state.si)
    }

    fn fabric<'a>(_: &Ctx<'_, Self>, state: &'a State) -> Fabric<'a> {
        state.fabric()
    }

    fn display_port(_: &Ctx<'_, Self>, state: &State, _: &PciEcam) -> Option<PciAddress> {
        state.display_port()
    }

    fn route_legacy_vga(_: &Ctx<'_, Self>, state: &State, root: &RootBridgePlan) {
        state.route_legacy_vga::<Df3>(root);
    }

    fn after_resources(_: &Ctx<'_, Self>, state: &mut State) -> Result<(), &'static str> {
        Silicon::pci_post(&state.soc, &state.si)
    }

    fn ready_to_boot(_: &Ctx<'_, Self>, _: &mut State, _: &PciEcam) -> Result<(), &'static str> {
        Ok(())
    }

    /// ReadyToBoot (SOC_DF §3.7, PSP_APOB §3.4, FCH_SP3 §2.3): the FCH late
    /// tasks, the DF's extended config off, PSP LockDFReg, and BootDone
    /// last, before the APs are parked.
    fn finalize(_: &Ctx<'_, Self>, state: &mut State) -> Result<(), &'static str> {
        step(0x80, "ReadyToBoot");
        steps::ready_to_boot(&state.soc, || Silicon::fch_late::<V>(&state.soc, &state.si))
    }

    /// BootDone is the last command of [`Init::finalize`].
    fn boot_done(_: &Ctx<'_, Self>, _: &mut State) -> Result<(), &'static str> {
        Ok(())
    }
}

impl<V: Variant> crate::flow::Soc for Iod<V> {
    const TSEG_SIZE: u32 = crate::sp3::smm::TSEG_SIZE as u32;
    const PCIE: Option<fstart_pci::pcie::FabricPolicy> =
        Some(fstart_pci::pcie::FabricPolicy::SERVER);
    type Flow = sp3::Flow;

    fn reset_image(hw: &sp3::Hw, flow: &sp3::Flow) -> Option<&'static [u8]> {
        sp3::reset_image(hw, flow)
    }

    fn map(
        hw: &mut sp3::Hw,
        config: &mut sp3::Config,
        _: &crate::board::Facts,
        msr: &NativeMsr,
        _: Tsc,
    ) -> Result<Mapped<Self>, &'static str> {
        sp3::map(hw, config, msr)
    }

    /// EINJ's scratch pages, selected with the live routing map.
    fn smm_memory(ctx: &Ctx<'_, Self>, state: &mut State) -> Result<Reserved, &'static str> {
        sp3::smm_memory(ctx.memory.e820, state)
    }

    fn install_smm(
        ctx: &Ctx<'_, Self>,
        state: &mut State,
        mp: &MpHandle,
        flow: &sp3::Flow,
    ) -> Result<(), &'static str> {
        let usb = (
            Silicon::usb_buses(&state.soc, &state.si)?,
            Silicon::usb_bus_count(&state.soc),
        );
        sp3::install_smm(ctx.board, state, mp, flow, usb)
    }

    fn tables(
        ctx: &Ctx<'_, Self>,
        silicon: &mut Up<Self>,
        pci: &PciEcam,
        flow: &sp3::Flow,
        smbios: &fstart_acpi::smbios::SmbiosIdentity<'_>,
        acpi: crate::acpi::Board,
    ) -> Tables {
        let numa = Silicon::numa::<V>(&silicon.state.soc, &silicon.state.si);
        let nbios = silicon.state.si.nbios.clone();
        sp3::tables(ctx.board, silicon, (numa, &nbios), pci, flow, smbios, acpi)
    }

    fn launch(
        handoff: fstart_payload::Handoff<'_>,
        _: &Ctx<'_, Self>,
        state: &State,
        flow: &sp3::Flow,
        options: &fstart_options::Report,
    ) -> ! {
        sp3::launch(handoff, state, flow, options)
    }
}
