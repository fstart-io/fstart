// SPDX-License-Identifier: MIT OR Apache-2.0
//! Phoenix silicon initialization through [`Init`]:
//! [`Init::init_fch`] checks the SMU, routes the root complex and runs the
//! NBIO early init ([`super::fabric`]), logs the memory map, sets up the
//! FCH, the board's early GPIOs and the eSPI link and stages the USB setup
//! ([`super::fch`]); [`Init::train_dxio`] trains the board's ports
//! ([`super::mpio`]) and starts USB; [`Init::init_chipset`] programs the
//! GPU's DRAM map ([`super::gfx`]) and the SMU ([`super::cpu::init_smu`]),
//! and the CPU steps bring up every thread ([`super::cpu`]). The late steps
//! are the PSP's commands, SMM and the tables ([`super::late`],
//! [`super::tables`]).
use super::{Config, ECAM, ECAM_BUSES, Phoenix, fabric::Routed};
use crate::soc::{Ctx, Entered, Fabric, Hw, Init, Soc as _};
use fstart_arch::x86::cpu::msr::NativeMsr;
use fstart_core::description::PciRootInfo;
use fstart_driver_amd::{
    ccx::{brand, phx::Identity, tsc::Tsc},
    df,
    fch::{
        FchHw, Native,
        gpio::{Gpio, Pad, Pull},
        tacoma::{EARLY_AOAC, UARTS},
    },
    psp,
    smu::v13_0_4,
};
use fstart_log::Hex;
use fstart_pci::ecam::GlobalEcam;

/// What the chipset step leaves for the CPU steps.
pub struct Chipset {
    /// The root bridge as routed.
    pub(super) routed: Routed,
    pub(super) cpu: super::cpu::Cpus,
    mpio: super::mpio::Trained,
}

/// What the late steps keep: the root bridge, the PSP and the bridges'
/// interrupt routes ([`super::late::Late`]), the BSP's APIC ID.
pub struct State {
    pub(super) routed: Routed,
    pub(super) late: super::late::Late,
    pub(super) bsp_apic: u8,
}

impl State {
    /// The PCI bridges that will have devices in the DSDT.
    pub fn bridges(&self) -> &[crate::acpi::prt::Bridge] {
        &self.late.routes
    }

    /// Resolve a board port to the physical control registers assigned by MPIO.
    pub fn physical_port(
        &self,
        port: fstart_driver_amd::dxio::phx::Port,
    ) -> Option<super::acpi::storage::PhysicalPort> {
        self.late
            .mpio
            .ports
            .iter()
            .find(|b| b.engine.port == port)
            .map(Into::into)
    }
}

impl Init for Phoenix {
    const NAME: &'static str = "phoenix";

    type Config = Config;
    type Identity = Identity;
    type Hw = Hw<Self>;
    type Lanes<'a> = super::mpio::Lanes<'a>;
    type Runtime = ();
    /// The root bridge as routed, for enumeration and the tables
    /// ([`Routed::fabric`]), and the USB setup staged in the SMU for after
    /// MPIO ([`super::fch::usb_after_training`]).
    type FchUp = (Routed, fstart_driver_amd::fch::tacoma::usb::Staged);
    /// The trained ports, and the routed root bridge the later steps need.
    type Trained = (Routed, super::mpio::Trained);
    type Chipset = Chipset;
    type Cpu = super::cpu::Cpu;
    type State = State;

    /// ECAM, then the console: legacy decode, AOAC power of the early
    /// devices and the console UART, its pads. The FCH has no PM index:
    /// the ACPI MMIO decode is on from reset.
    fn enter(config: &Config, msr: &NativeMsr) -> Entered<Self> {
        fstart_driver_amd::fch::post_native(0x30);
        fstart_driver_amd::ccx::msr::enable_ecam(msr, ECAM, ECAM_BUSES);
        fstart_pci::ecam::init(ECAM as usize);
        let clock = Tsc::measured(msr);
        // SAFETY: BSP only, single-threaded cold boot; the ACPI MMIO and the
        // ECAM are decoded.
        let fch = unsafe { Native::new(Tsc::native(msr)) };
        let pre_init = console_pre_init(&fch, config, clock);
        // SAFETY: BSP-only silicon init serializes all die register accesses.
        let dies = unsafe { df::dies(GlobalEcam) }.collect();
        Entered {
            hw: Hw { fch, dies },
            clock,
            pre_init,
        }
    }

    fn identify(_: &Hw<Self>, _: &Config, clock: Option<Tsc>) -> Result<Identity, &'static str> {
        let (signature, _, _, _) = fstart_arch::x86::cpuid(1);
        let identity = Identity::from_cpuid(signature).ok_or("CPU identification")?;
        fstart_log::info!(
            "fstart: AMD {} ({}) cold boot, TSC {} MHz",
            identity.name(),
            Hex(signature.into()),
            clock.map_or(0, |clock| clock.mhz())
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

    /// Read as Raven's: the APOB from its header's first entry, without the
    /// server SoCs' hole types. The late PSP session uses its MMIO BAR.
    fn psp(_: &Hw<Self>) -> psp::Variant {
        psp::Variant::Rv
    }

    /// The SMU answers, the DF routes the root complex, the NBIO early
    /// init; the memory map, then the FCH ([`super::fch::init`]), the
    /// board's early GPIOs, the eSPI link and the USB setup staged for after
    /// MPIO.
    fn init_fch(ctx: &Ctx<'_, Self>) -> Result<Self::FchUp, &'static str> {
        let die = &ctx.hw.dies[0];
        let mut delay = ctx.clock;
        let smn = die.smn();
        Phoenix::SMU
            .test(&smn, &mut delay)
            .map_err(|_| "SMU test message")?;
        let smu = super::smu(ctx);
        let name = brand::read(&smu, v13_0_4::GET_NAME);
        fstart_log::info!("phoenix: {}", brand::as_str(&name).trim_end());

        let routed = super::fabric::init(ctx)?;
        if let Some(pin_config) = ctx.config.acp_pin_config {
            if let Err(err) = fstart_driver_amd::acp::configure_v6_3(&smn, pin_config, &mut delay) {
                fstart_log::warn!(
                    "phoenix: ACP pin config failed at {:#x} (val={:#x})",
                    err.register,
                    err.value
                );
            } else {
                fstart_log::info!("phoenix: ACP pin config {:#x}", pin_config as u32);
            }
        }

        let memory = ctx.memory;
        fstart_log::info!(
            "phoenix: TSEG {} + {}",
            Hex(memory.tseg),
            Hex(u64::from(memory.tseg_size))
        );
        for entry in memory.e820.entries() {
            let (addr, size, kind) = (entry.addr, entry.size, entry.kind);
            fstart_log::info!(
                "phoenix: e820 {}..{} type {}",
                Hex(addr),
                Hex(addr + size),
                kind
            );
        }
        super::fch::init(ctx)?;
        let gpio = ctx.hw.gpio();
        for table in ctx.config.fch.early_gpios {
            gpio.configure(table, &[]).map_err(|_| "board GPIOs")?;
        }
        super::fch::espi_link(ctx)?;
        let usb = super::fch::usb_before_training(ctx)?;
        Ok((routed, usb))
    }

    /// The board's ports through MPIO, then USB (SMU 0x2B) as openSIL
    /// starts it after training.
    async fn train_dxio<'a, 'b>(
        ctx: &'a Ctx<'a, Self>,
        (routed, usb): Self::FchUp,
        lanes: Self::Lanes<'b>,
    ) -> Result<(Routed, super::mpio::Trained), &'static str> {
        if lanes.gpp_clocks {
            super::fch::gpp_clocks(ctx, lanes.ports);
        }
        let trained = super::mpio::train(ctx, routed.buses, lanes).await?;
        super::fch::usb_after_training(ctx, usb).await?;
        super::mpio::usb4_hotplug(&ctx.config.fch.usb);
        Ok((routed, trained))
    }

    /// The GPU's DRAM map, then the SMU's power init.
    fn init_chipset(
        ctx: &Ctx<'_, Self>,
        trained: (Routed, super::mpio::Trained),
        (): (),
    ) -> Result<Chipset, &'static str> {
        let (routed, mpio) = trained;
        super::gfx::initialize(ctx)?;
        let cpu = super::cpu::init_smu(ctx)?;
        Ok(Chipset { routed, cpu, mpio })
    }

    fn cpu_driver(
        ctx: &Ctx<'_, Self>,
        chipset: &mut Chipset,
        microcode: Option<&'static [u8]>,
    ) -> Result<Self::Cpu, &'static str> {
        super::cpu::cpu_driver(ctx, &mut chipset.cpu, microcode)
    }

    fn threads(_: &Ctx<'_, Self>, chipset: &Chipset) -> Result<u16, &'static str> {
        Ok(super::cpu::threads(&chipset.cpu))
    }

    fn release_aps(ctx: &Ctx<'_, Self>, chipset: &Chipset, aps: u16) -> Result<(), u32> {
        super::cpu::release_aps(ctx, &chipset.cpu, aps)
    }

    fn cpu_errors(cpu: &Self::Cpu) -> u32 {
        cpu.errors()
    }

    /// The PMFW features, then the late steps' state.
    fn cpus_up(
        ctx: &Ctx<'_, Self>,
        chipset: Chipset,
        _: &fstart_arch::x86::mp::MpHandle,
        apic_ids: &[u32],
    ) -> Result<State, &'static str> {
        super::cpu::cpus_up(ctx, &chipset.cpu, apic_ids)?;
        let bsp_apic = apic_ids.first().copied().ok_or("BSP APIC ID")?;
        let nbio_ioapic = chipset.routed.bars.ioapic;
        Ok(State {
            routed: chipset.routed,
            late: super::late::Late::new(nbio_ioapic, chipset.mpio),
            bsp_apic: u8::try_from(bsp_apic).map_err(|_| "BSP APIC ID")?,
        })
    }

    fn fabric<'a>(ctx: &Ctx<'_, Self>, state: &'a State) -> Fabric<'a> {
        state.routed.fabric(Self::pci_segment(ctx.hw))
    }

    /// The GPU's bridge: the legacy VGA display is the GPU, not a display
    /// in the expansion bay.
    fn display_port(
        _: &Ctx<'_, Self>,
        _: &State,
        _: &fstart_pci::PciEcam,
    ) -> Option<fstart_pci::PciAddress> {
        Some(super::gfx::bridge())
    }

    /// VGAEn to the root bridge (openSIL `FabricEnableVgaMmio`, with
    /// `GfxProgramVgaEn`'s target, root bridge 0).
    fn route_legacy_vga(
        _: &Ctx<'_, Self>,
        _: &State,
        root: &fstart_driver_amd::df::plan::RootBridgePlan,
    ) {
        // SAFETY: node 0's DF, BSP only.
        let df = unsafe { df::v4::Df::new(GlobalEcam, 0) };
        df::v4::route_vga(&df, root.fabric_id);
    }

    /// LockDFReg (C2P 0x1B).
    fn after_resources(
        ctx: &Ctx<'_, Self>,
        state: &mut State,
        pci: &fstart_pci::PciEcam,
    ) -> Result<(), &'static str> {
        super::late::after_resources(ctx, &mut state.late, pci)
    }

    /// The IOAPICs, the vendor's late DF write, USB NBIF straps, and the
    /// bridges' routes.
    fn ready_to_boot(
        ctx: &Ctx<'_, Self>,
        state: &mut State,
        pci: &fstart_pci::PciEcam,
    ) -> Result<(), &'static str> {
        if let Err(error) = super::fch::ready_to_boot(ctx) {
            fstart_log::warn!("phoenix: FCH ready_to_boot: {}", error);
        }
        super::late::ready_to_boot(ctx, &mut state.late, pci, state.bsp_apic)
    }

    /// SmmLock (C2P 0x6C).
    fn finalize(ctx: &Ctx<'_, Self>, state: &mut State) -> Result<(), &'static str> {
        super::late::finalize(ctx, &mut state.late)
    }

    /// Persist APOB NV + CMOS memory-context-restore sign-off (matching
    /// `rs/init.rs`: sign-off happens once the boot is ready for the payload),
    /// then the PSP BootDone hook.
    fn boot_done(ctx: &Ctx<'_, Self>, state: &mut State) -> Result<(), &'static str> {
        if ctx.config.fch.memory_restore_signoff {
            super::late::keep_memory_context(ctx, &state.late);
        }
        super::late::boot_done(ctx, &mut state.late);
        Ok(())
    }
}

/// The FCH setup the console needs: legacy decode, AOAC power of the early
/// devices and the console UART, its pads.
fn console_pre_init(
    fch: &Native<Tsc>,
    config: &Config,
    clock: Option<Tsc>,
) -> Result<(), &'static str> {
    use fstart_driver_amd::fch::acpimmio;
    let mut delay = clock.ok_or("TSC frequency")?;
    let uart = *UARTS
        .get(usize::from(config.fch.console_uart))
        .ok_or("console UART")?;
    acpimmio::enable_legacy_decode(fch.acpi());
    acpimmio::power_devices(fch.acpi(), EARLY_AOAC, 10000, &mut delay).map_err(|_| "AOAC power")?;
    acpimmio::power_devices(fch.acpi(), &[uart.aoac], 10000, &mut delay)
        .map_err(|_| "AOAC power")?;
    // Range_0 comes out of reset enabled; clear legacy UART aliases.
    fstart_driver_amd::fch::uart::set_legacy_decode(fch, 0);
    let pins = [
        Pad::native(uart.tx.0, uart.tx.1, Pull::None),
        Pad::native(uart.rx.0, uart.rx.1, Pull::None),
    ];
    Gpio::new(fch.acpi(), Phoenix::GPIO_BANK)
        .configure(&pins, &[])
        .map_err(|_| "console pads")
}
