// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Phoenix silicon init as the steps of [`Init`], up to its checkpoint:
//! [`Init::init_fch`] checks the SMU, routes the root complex and runs the
//! NBIO early init ([`super::fabric`]), logs the memory map and programs
//! the board's early GPIOs; [`Init::train_dxio`] trains the board's ports
//! ([`super::mpio`]); [`Init::init_chipset`] programs the GPU's DRAM map
//! ([`super::gfx`]) and the SMU ([`super::cpu::init_smu`]), and the CPU
//! steps bring up every thread ([`super::cpu`]). SMM, PCI and the tables
//! aren't ported yet: [`Init::cpus_up`] stops the flow.
use super::{Config, ECAM, ECAM_BUSES, Phoenix, fabric::Routed};
use crate::soc::{Ctx, Entered, Fabric, Hw, Init, Soc as _};
use core::convert::Infallible;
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
    smu::{Smu, v13_0_4},
};
use fstart_log::Hex;
use fstart_pci::ecam::GlobalEcam;

/// What the chipset step leaves for the CPU steps and, once SMM and PCI
/// are ported, the State after them.
#[expect(dead_code, reason = "read by the State after cpus_up, not ported yet")]
pub struct Chipset {
    /// The root bridge as routed.
    pub(super) routed: Routed,
    /// The trained PCIe ports.
    pub(super) trained: super::mpio::Trained,
    /// The GPU's frame buffer.
    pub(super) uma: fstart_driver_amd::apob::sysmap::Hole,
    pub(super) cpu: super::cpu::Cpus,
}

impl Init for Phoenix {
    const NAME: &'static str = "phoenix";

    type Config = Config;
    type Identity = Identity;
    type Hw = Hw<Self>;
    type Lanes<'a> = super::mpio::Lanes<'a>;
    type Runtime = ();
    /// The root bridge as routed, for enumeration and the tables
    /// ([`Routed::fabric`]).
    type FchUp = Routed;
    /// The trained ports, and the routed root bridge the later steps need.
    type Trained = (Routed, super::mpio::Trained);
    type Chipset = Chipset;
    type Cpu = super::cpu::Cpu;
    type State = Infallible;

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
    /// server SoCs' hole types. The flow uses no PSP mailbox before the
    /// checkpoint.
    fn psp(_: &Hw<Self>) -> psp::Variant {
        psp::Variant::Rv
    }

    /// The SMU answers, the DF routes the root complex, the NBIO early
    /// init; the memory map, then the board's early GPIOs. The board's own
    /// work comes next, then its checkpoint.
    fn init_fch(ctx: &Ctx<'_, Self>) -> Result<Routed, &'static str> {
        let die = &ctx.hw.dies[0];
        let mut delay = ctx.clock;
        let smn = die.smn();
        Phoenix::SMU
            .test(&smn, &mut delay)
            .map_err(|_| "SMU test message")?;
        let smu = Smu::new(smn, Phoenix::SMU, ctx.clock, v13_0_4::MESSAGE_COUNT);
        let name = brand::read(&smu, v13_0_4::GET_NAME);
        fstart_log::info!("phoenix: {}", brand::as_str(&name).trim_end());

        let routed = super::fabric::init(ctx)?;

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
        let gpio = ctx.hw.gpio();
        for table in ctx.config.fch.early_gpios {
            gpio.configure(table, &[]).map_err(|_| "board GPIOs")?;
        }
        Ok(routed)
    }

    /// The board's ports through MPIO.
    fn train_dxio(
        ctx: &Ctx<'_, Self>,
        routed: Routed,
        ports: super::mpio::Lanes<'_>,
    ) -> Result<(Routed, super::mpio::Trained), &'static str> {
        let trained = super::mpio::train(ctx, routed.buses, ports)?;
        Ok((routed, trained))
    }

    /// The GPU's DRAM map, then the SMU's power init.
    fn init_chipset(
        ctx: &Ctx<'_, Self>,
        trained: (Routed, super::mpio::Trained),
        (): (),
    ) -> Result<Chipset, &'static str> {
        let (routed, trained) = trained;
        let uma = super::gfx::initialize(ctx)?;
        let cpu = super::cpu::init_smu(ctx, ctx.config.smu_table_version)?;
        Ok(Chipset {
            routed,
            trained,
            uma,
            cpu,
        })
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

    /// The PMFW features; then the flow stops: SMM, PCI and the tables
    /// aren't ported.
    fn cpus_up(
        ctx: &Ctx<'_, Self>,
        chipset: Chipset,
        _: &fstart_arch::x86::mp::MpHandle,
        apic_ids: &[u32],
    ) -> Result<Infallible, &'static str> {
        super::cpu::cpus_up(ctx, &chipset.cpu, apic_ids)?;
        Err("SMM, PCI and the tables")
    }

    fn fabric<'a>(_: &Ctx<'_, Self>, state: &'a Infallible) -> Fabric<'a> {
        match *state {}
    }

    /// The GPU's bridge: the legacy VGA display is the GPU, not a display
    /// in the expansion bay.
    fn display_port(
        _: &Ctx<'_, Self>,
        _: &Infallible,
        _: &fstart_pci::PciEcam,
    ) -> Option<fstart_pci::PciAddress> {
        Some(super::gfx::bridge())
    }

    /// VGAEn to the root bridge (openSIL `FabricEnableVgaMmio`, with
    /// `GfxProgramVgaEn`'s target, root bridge 0).
    fn route_legacy_vga(
        _: &Ctx<'_, Self>,
        _: &Infallible,
        root: &fstart_driver_amd::df::plan::RootBridgePlan,
    ) {
        // SAFETY: node 0's DF, BSP only.
        let df = unsafe { df::v4::Df::new(GlobalEcam, 0) };
        df::v4::route_vga(&df, root.fabric_id);
    }

    fn after_resources(_: &Ctx<'_, Self>, state: &mut Infallible) -> Result<(), &'static str> {
        match *state {}
    }

    fn ready_to_boot(
        _: &Ctx<'_, Self>,
        state: &mut Infallible,
        _: &fstart_pci::PciEcam,
    ) -> Result<(), &'static str> {
        match *state {}
    }

    fn finalize(_: &Ctx<'_, Self>, state: &mut Infallible) -> Result<(), &'static str> {
        match *state {}
    }

    fn boot_done(_: &Ctx<'_, Self>, state: &mut Infallible) -> Result<(), &'static str> {
        match *state {}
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
