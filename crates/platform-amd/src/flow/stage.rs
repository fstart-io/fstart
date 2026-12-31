// SPDX-License-Identifier: MIT OR Apache-2.0
use super::{Boot, Ctx, Mapped, Memory, Silicon, Soc, Tables};
use crate::mp;
use crate::soc::Entered;
use fstart_arch::x86::cpu::msr::NativeMsr;
use fstart_core::services::{ConsoleDevice, memory_detect::E820State};
use fstart_driver_amd::{apob::Apob, ccx::tsc::Tsc, fch::post_native as post};
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::{Hex, StaticConsole};
use fstart_pci::PciEcam;

fn halt() -> ! {
    fstart_arch::x86::boot::halt()
}

pub fn fail<S: Soc>(what: &'static str) -> ! {
    fstart_log::error!("{}: {} failed, halting", S::NAME, what);
    fstart_log::flush();
    halt()
}

pub fn enter<S: Soc>(board: crate::board::Facts, config: S::Config) -> Early<S> {
    Early::enter(board, config)
}

pub struct Early<S: Soc> {
    board: crate::board::Facts,
    config: S::Config,
    msr: NativeMsr,
    entered: Entered<S>,
    boot: Boot,
}

#[repr(C, align(8))]
struct TimestampTable([u8; fstart_timestamp::table_size(64)]);

static mut TIMESTAMPS: TimestampTable = TimestampTable([0; fstart_timestamp::table_size(64)]);

impl<S: Soc> Early<S> {
    fn enter(board: crate::board::Facts, config: S::Config) -> Self {
        // A slot replaces the reset image, including the BSP's BIST word.
        let bist = fstart_arch::x86::psp_reset::bsp_bist();
        if bist != 0 {
            fstart_log::error!("{}: BSP BIST {}", S::NAME, Hex(bist.into()));
            fail::<S>("BIST");
        }
        let boot = S::flash(&config, &board)
            .and_then(|view| Boot::enter(S::NAME, view))
            .unwrap_or_else(|what| {
                // The console lives in the selected image, not the reset stub.
                post(0xee);
                fail::<S>(what)
            });
        // SAFETY: BSP-only single-threaded entry; BSS table lives for the entire
        // stage lifetime and is never aliased outside `fstart_timestamp`.
        unsafe {
            let ptr = core::ptr::addr_of_mut!(TIMESTAMPS.0).cast::<u8>();
            fstart_timestamp::init(ptr, fstart_timestamp::table_size(64), 0);
        }
        fstart_timestamp::add(fstart_timestamp::id::RAMSTAGE_START);
        // SAFETY: BSP only, single-threaded cold boot.
        let msr = unsafe { NativeMsr::new() };
        let entered = S::enter(&config, &msr);
        Self {
            board,
            config,
            msr,
            entered,
            boot,
        }
    }

    pub fn hw(&self) -> &S::Hw {
        &self.entered.hw
    }

    pub fn fail(&self, what: &'static str) -> ! {
        fail::<S>(what)
    }

    pub fn console(
        self,
        slot: &'static StaticConsole<Ns16550>,
        config: fstart_driver_uart::ns16550::Ns16550Config,
    ) -> Stage<S, Console> {
        let Self {
            board,
            config: mut soc_config,
            msr,
            boot,
            entered:
                Entered {
                    mut hw,
                    clock,
                    pre_init,
                },
        } = self;
        post(0x31);
        let Ok(mut console) = Ns16550::new(config) else {
            fail::<S>("console")
        };
        if console.init().is_err() {
            fail::<S>("console")
        }
        // Also in a slot's stage: the RO that started it can be an older build,
        // which leaves the input there.
        console.discard_input();
        let console = slot.install(console);
        fstart_timestamp::add(fstart_timestamp::id::CONSOLE_READY);
        fstart_log::info!("{} ramstage: {}", S::NAME, boot.region.label());
        if let Some(reason) = boot.region.recovery_reason() {
            fstart_log::warn!("RO recovery: {}", reason.as_str());
        } else if let Some(active) = boot.region.handoff() {
            fstart_log::info!(
                "boot: fw={} sec={} trial={}",
                active.fw_version.get(),
                active.sec_version.get(),
                active.trial_active
            );
        }
        if let Err(what) = pre_init {
            fail::<S>(what);
        }

        let identity = match S::identify(&hw, &soc_config, clock) {
            Ok(identity) => identity,
            Err(what) => fail::<S>(what),
        };
        let Some(clock) = clock else {
            fail::<S>("CPU identification")
        };
        fstart_timestamp::add(fstart_timestamp::id::MOUNT_BOOT_MEDIA);
        let Mapped {
            top_mem,
            top_mem2,
            apob,
            tseg,
            e820,
            nvram,
            options,
            flow,
        } = S::map(&mut hw, &mut soc_config, &board, &msr, &boot)
            .unwrap_or_else(|what| fail::<S>(what));
        post(0x32);

        Stage {
            machine: Machine {
                board,
                config: soc_config,
                console,
                hw,
                msr,
                clock,
                identity,
                top_mem,
                top_mem2,
                apob,
                tseg,
                e820,
                boot,
                nvram,
                options,
                flow,
            },
            phase: Console,
        }
    }
}

struct Machine<S: Soc> {
    board: crate::board::Facts,
    config: S::Config,
    console: &'static Ns16550,
    hw: S::Hw,
    msr: NativeMsr,
    clock: Tsc,
    identity: S::Identity,
    top_mem: u64,
    top_mem2: Option<u64>,
    apob: Option<Apob<'static>>,
    tseg: u64,
    e820: E820State,
    boot: Boot,
    nvram: Option<&'static [u8]>,
    options: fstart_options::Report,
    flow: S::Flow,
}

pub struct Stage<S: Soc, P> {
    machine: Machine<S>,
    phase: P,
}

pub struct Console;

pub struct FchUp<S: Soc>(S::FchUp);

pub struct Trained<S: Soc>(S::Trained);

pub struct Chipset<S: Soc>(S::Chipset);

pub struct Cpus<S: Soc>(Silicon<S>);

pub struct Enumerated<S: Soc> {
    silicon: Silicon<S>,
    pci: PciEcam,
}

pub struct Ready<S: Soc> {
    silicon: Silicon<S>,
    pci: PciEcam,
}

pub struct Published<S: Soc> {
    silicon: Silicon<S>,
    pci: PciEcam,
    tables: Tables,
    #[cfg(feature = "payload-uefi-basic")]
    peripherals: super::Peripherals,
}

impl<S: Soc> Machine<S> {
    fn ctx(&self) -> Ctx<'_, S> {
        Ctx {
            config: &self.config,
            board: &self.board,
            boot: &self.boot,
            identity: self.identity,
            hw: &self.hw,
            msr: &self.msr,
            clock: self.clock,
            memory: Memory {
                top_mem: self.top_mem,
                top_mem2: self.top_mem2,
                apob: self.apob.as_ref(),
                tseg: self.tseg,
                tseg_size: S::TSEG_SIZE,
                e820: &self.e820,
            },
        }
    }
}

impl<S: Soc, P> Stage<S, P> {
    pub fn config(&self) -> &S::Config {
        &self.machine.config
    }

    pub fn identity(&self) -> S::Identity {
        self.machine.identity
    }

    pub fn memory(&self) -> Memory<'_> {
        self.machine.ctx().memory
    }

    pub fn hw(&self) -> &S::Hw {
        &self.machine.hw
    }

    pub fn clock(&self) -> Tsc {
        self.machine.clock
    }

    pub fn fail(&self, what: &'static str) -> ! {
        fail::<S>(what)
    }

    pub fn resolve_options<C: Clone>(
        &mut self,
        knobs: &'static [fstart_options::Knob<C>],
        config: &mut C,
        check: impl FnOnce(&C) -> Result<(), &'static str>,
    ) {
        let machine = &mut self.machine;
        crate::options::resolve(machine.nvram, knobs, config, &mut machine.options, check);
    }

    pub fn resolve_set<C: Clone>(
        &mut self,
        set: &'static fstart_options::OptionSet<C>,
        check: impl FnOnce(&C) -> Result<(), &'static str>,
    ) -> C {
        let mut config = set.board.clone();
        self.resolve_options(set.knobs, &mut config, check);
        config
    }
}

impl<S: Soc> Stage<S, Console> {
    pub fn config_mut(&mut self) -> &mut S::Config {
        &mut self.machine.config
    }

    pub fn init_fch(self) -> Stage<S, FchUp<S>> {
        fstart_timestamp::add(fstart_timestamp::id::INIT_FCH);
        let up = S::init_fch(&self.machine.ctx()).unwrap_or_else(|what| fail::<S>(what));
        Stage {
            machine: self.machine,
            phase: FchUp(up),
        }
    }
}

impl<S: Soc> Stage<S, FchUp<S>> {
    pub fn train_dxio(self, lanes: S::Lanes<'_>) -> Stage<S, Trained<S>> {
        fstart_core::task::block_on(self.train_dxio_async(lanes))
    }

    pub async fn train_dxio_async(self, lanes: S::Lanes<'_>) -> Stage<S, Trained<S>> {
        fstart_timestamp::add(fstart_timestamp::id::TRAIN_DXIO);
        let Stage {
            machine,
            phase: FchUp(up),
        } = self;
        let trained = {
            let ctx = machine.ctx();
            S::train_dxio(&ctx, up, lanes)
                .await
                .unwrap_or_else(|what| fail::<S>(what))
        };
        Stage {
            machine,
            phase: Trained(trained),
        }
    }
}

impl<S: Soc> Stage<S, Trained<S>> {
    pub fn init_chipset(self, runtime: S::Runtime) -> Stage<S, Chipset<S>> {
        fstart_timestamp::add(fstart_timestamp::id::INIT_CHIPSET);
        let Stage {
            machine,
            phase: Trained(trained),
        } = self;
        let chipset = S::init_chipset(&machine.ctx(), trained, runtime)
            .unwrap_or_else(|what| fail::<S>(what));
        Stage {
            machine,
            phase: Chipset(chipset),
        }
    }
}

impl<S: Soc> Stage<S, Chipset<S>> {
    pub fn start_cpus(self) -> Stage<S, Cpus<S>> {
        fstart_timestamp::add(fstart_timestamp::id::START_CPUS);
        let Stage {
            mut machine,
            phase: Chipset(chipset),
        } = self;
        let (cpus, mut state) =
            bring_up_cpus(&machine, chipset).unwrap_or_else(|what| fail::<S>(what));
        let reserved =
            S::smm_memory(&machine.ctx(), &mut state).unwrap_or_else(|what| fail::<S>(what));
        for range in reserved {
            crate::media::reserve(&mut machine.e820, range.start, range.end - range.start)
                .unwrap_or_else(|what| fail::<S>(what));
        }
        fstart_timestamp::add(fstart_timestamp::id::INSTALL_SMM);
        let silicon = install_smm(&machine, cpus, state).unwrap_or_else(|what| fail::<S>(what));
        Stage {
            machine,
            phase: Cpus(silicon),
        }
    }
}

fn bring_up_cpus<S: Soc>(
    machine: &Machine<S>,
    mut chipset: S::Chipset,
) -> Result<(mp::Cpus, S::State), &'static str> {
    let ctx = machine.ctx();
    let cpu = S::cpu_driver(&ctx, &mut chipset, fstart_stage::microcode_blob())?;
    let threads = S::threads(&ctx, &chipset)?;
    if S::x2apic(&ctx, &chipset) && !fstart_arch::x86::lapic::Lapic::enable_x2apic() {
        return Err("x2APIC");
    }
    let use_sipi = S::use_sipi_ap_launch(&ctx, &chipset);
    let cpus = mp::start(
        S::NAME,
        &cpu,
        || S::cpu_errors(&cpu),
        threads,
        ctx.board.max_cpus,
        use_sipi,
        |aps| S::release_aps(&ctx, &chipset, aps),
    )?;
    let state = S::cpus_up(&ctx, chipset, &cpus.mp, &cpus.apic_ids)?;
    Ok((cpus, state))
}

fn install_smm<S: Soc>(
    machine: &Machine<S>,
    cpus: mp::Cpus,
    mut state: S::State,
) -> Result<Silicon<S>, &'static str> {
    let ctx = machine.ctx();
    S::install_smm(&ctx, &mut state, &cpus.mp, &machine.flow)?;
    S::before_enumeration(&ctx, &mut state)?;
    let (devices, aml) = S::acpi_devices(ctx.config, &state)?;
    Ok(Silicon {
        cpus,
        devices,
        aml,
        tables: alloc::vec::Vec::new(),
        framebuffer: None,
        legacy_vga: None,
        state,
    })
}

impl<S: Soc> Stage<S, Cpus<S>> {
    pub fn scan_bus(self) -> Stage<S, Enumerated<S>> {
        fstart_timestamp::add(fstart_timestamp::id::BUS_SCAN);
        let Stage {
            machine,
            phase: Cpus(mut silicon),
        } = self;
        let ctx = machine.ctx();
        let mut pci = enumerate::<S>(&ctx, &silicon, &machine.clock);
        if let Some(policy) = S::PCIE {
            let pcie = pci.configure_pcie(&policy, &machine.clock, |port| {
                S::link_power(&silicon.state, port)
            });
            fstart_log::info!(
                "pci: fabric pass mps={} ari={} acs={} retrain={} aer={}",
                pcie.mps_updated,
                pcie.ari_enabled,
                pcie.acs_enabled,
                pcie.links_retrained,
                pcie.aer_cleared,
            );
        }
        silicon.legacy_vga = legacy_vga::<S>(&ctx, &silicon.state, &mut pci);
        // PCI resources become known after AMD's required MP and SMU steps.
        // Extend cacheability coherently on all CPUs without replacing AMD's
        // fixed DRAM routing, high-memory TOM2WB or the existing RAM/ROM MTRRs.
        let wc = pci
            .prefetchable_vga_windows()
            .map(|window| (window.base, window.size));
        // SAFETY: BSP owns MP dispatch; interrupts are disabled, APs are online,
        // and only allocated prefetchable VGA BARs are eligible.
        if let Err(error) =
            unsafe { fstart_arch::x86::mtrr::install_write_combining(wc, &silicon.cpus.mp) }
        {
            if error == fstart_core::services::ServiceError::NotSupported {
                fstart_log::warn!(
                    "mtrr: framebuffer WC unavailable; preserving existing cache policy"
                );
            } else {
                fail::<S>("framebuffer cache policy");
            }
        }
        if let Err(what) = S::after_resources(&ctx, &mut silicon.state, &pci) {
            fail::<S>(what);
        }
        Stage {
            machine,
            phase: Enumerated { silicon, pci },
        }
    }
}

impl<S: Soc> Stage<S, Enumerated<S>> {
    pub fn pci(&self) -> &fstart_pci::PciEcam {
        &self.phase.pci
    }

    pub fn configured_display(&self) -> Option<fstart_pci::PciAddress> {
        let pci = self.pci();
        let port = S::display_port(&self.machine.ctx(), &self.phase.silicon.state, pci)?;
        pci.legacy_vga_display(Some(port))
    }

    pub fn set_framebuffer(&mut self, framebuffer: fstart_core::services::FramebufferInfo) {
        self.phase.silicon.framebuffer = Some(framebuffer);
    }

    pub fn ready_to_boot(self) -> Stage<S, Ready<S>> {
        fstart_timestamp::add(fstart_timestamp::id::READY_TO_BOOT);
        let Stage {
            machine,
            phase: Enumerated { mut silicon, pci },
        } = self;
        let ctx = machine.ctx();
        if let Err(what) = S::ready_to_boot(&ctx, &mut silicon.state, &pci) {
            fail::<S>(what);
        }
        if let Err(what) = S::init_display(&mut silicon, &ctx, &pci) {
            fail::<S>(what);
        }
        Stage {
            machine,
            phase: Ready { silicon, pci },
        }
    }
}

impl<S: Soc> Stage<S, Ready<S>> {
    pub fn emit_tables(self, smbios: &crate::acpi::SmbiosIdentity<'_>) -> Stage<S, Published<S>> {
        let board = self.machine.board.acpi_board;
        self.emit_tables_with(smbios, |_| board())
    }

    pub fn emit_tables_with(
        self,
        smbios: &crate::acpi::SmbiosIdentity<'_>,
        board: impl FnOnce(&S::State) -> crate::acpi::Board,
    ) -> Stage<S, Published<S>> {
        fstart_timestamp::add(fstart_timestamp::id::EMIT_TABLES);
        let Stage {
            machine,
            phase: Ready { mut silicon, pci },
        } = self;
        let ctx = machine.ctx();
        S::end_of_post(&ctx, &mut silicon.state);
        let acpi = board(&silicon.state);
        let smbios = crate::acpi::SmbiosIdentity {
            ipmi: smbios.ipmi.or(acpi.ipmi.map(|kcs| kcs.smbios())),
            ..*smbios
        };
        let tables = S::tables(&ctx, &mut silicon, &pci, &machine.flow, &smbios, acpi);
        #[cfg(feature = "payload-uefi-basic")]
        let peripherals = S::peripherals(&ctx, &machine.config);
        Stage {
            machine,
            phase: Published {
                silicon,
                pci,
                tables,
                #[cfg(feature = "payload-uefi-basic")]
                peripherals,
            },
        }
    }
}

impl<S: Soc> Stage<S, Published<S>> {
    pub fn boot(self) -> ! {
        fstart_timestamp::add(fstart_timestamp::id::FINALIZE);
        let Stage {
            machine,
            phase:
                Published {
                    mut silicon,
                    pci,
                    tables,
                    #[cfg(feature = "payload-uefi-basic")]
                    peripherals,
                },
        } = self;
        let ctx = machine.ctx();
        if let Err(what) = S::finalize(&ctx, &mut silicon.state) {
            fail::<S>(what);
        }
        post(0x43);

        fstart_timestamp::add(fstart_timestamp::id::MAP_PAYLOAD_RAM);
        if S::map_payload_ram(&machine.e820, &pci).is_err() {
            fail::<S>("page tables");
        }
        fstart_timestamp::add(fstart_timestamp::id::PARK_APS);
        if silicon.cpus.mp.park().is_err() {
            fail::<S>("parking the APs");
        }
        fstart_timestamp::add(fstart_timestamp::id::BOOT_DONE);
        if let Err(what) = S::boot_done(&ctx, &mut silicon.state) {
            fail::<S>(what);
        }
        fstart_log::info!("{}: starting the payload", S::NAME);
        post(0x44);
        fstart_timestamp::add(fstart_timestamp::id::LOAD_PAYLOAD);
        use fstart_payload::{AcpiTables, Description, Handoff, Placement};
        let mut description = Description::new(machine.e820.entries(), machine.boot.region.ffs);
        description.console = Some(machine.console);
        description.acpi = tables.rsdp.map(AcpiTables::at);
        let acpi_s5 = [tables.s5];
        description.acpi_s5 = &acpi_s5;
        description.smbios = tables.smbios;
        description.acpi_devices = &silicon.devices;
        description.framebuffer = silicon.framebuffer;
        let segments = S::pci_segments(&machine.hw);
        description.pci_roots = &segments;
        let mut handoff = Handoff {
            #[cfg(feature = "payload-uefi-basic")]
            uefi: fstart_payload::crabefi::UefiServices {
                peripherals,
                ..Default::default()
            },
            ..Handoff::new(description, Placement::default())
        };
        let writer = S::prepare_payload(
            &mut handoff,
            &ctx,
            &silicon.state,
            &machine.flow,
            &machine.options,
        );
        machine.boot.launch(handoff, writer)
    }
}

fn legacy_vga<S: Soc>(
    ctx: &Ctx<'_, S>,
    state: &S::State,
    pci: &mut PciEcam,
) -> Option<fstart_pci::PciAddress> {
    let display = S::display_port(ctx, state, pci)
        .and_then(|port| pci.legacy_vga_display(Some(port)))
        .or_else(|| pci.legacy_vga_display(None));
    let fabric = S::fabric(ctx, state);
    let forwarded = display.and_then(|display| Some((display, pci.forward_legacy_vga(display)?)));
    if forwarded.is_none() {
        pci.close_legacy_vga();
    }
    let display = forwarded.map(|(display, _)| display);
    let Some(root) = forwarded
        .map(|(_, root)| root)
        .or_else(|| fabric.bridges.iter().position(|rb| rb.primary))
    else {
        fail::<S>("legacy VGA")
    };
    if pci.forward_legacy_vga_memory(root).is_err() {
        fail::<S>("legacy VGA");
    }
    S::route_legacy_vga(ctx, state, &fabric.bridges[root]);
    if let Some(display) = display {
        fstart_log::info!(
            "PCI {}:{}.{}: legacy VGA, root bridge {}",
            Hex(display.bus().into()),
            Hex(display.device().into()),
            display.function(),
            root
        );
    }
    display
}

fn enumerate<S: Soc>(ctx: &Ctx<'_, S>, silicon: &Silicon<S>, clock: &Tsc) -> PciEcam {
    let Some(roots) = S::fabric(ctx, &silicon.state).roots() else {
        fail::<S>("PCI root")
    };
    let mut ecam = match PciEcam::new(roots) {
        Ok(ecam) => ecam,
        Err(_) => fail::<S>("PCI root"),
    };
    if let Err(err) = ecam.enumerate_and_allocate(Some(clock)) {
        fstart_log::error!(
            "pci: enumerate_and_allocate failed ({:?}), devices={}",
            err,
            ecam.devices().count()
        );
        fail::<S>("PCI enumeration");
    }
    for address in ecam.devices() {
        if let Some(device) = ecam.device(address) {
            let id = device.read32(0);
            let class = device.read32(8) >> 8;
            fstart_log::info!(
                "PCI {}:{}.{} {} class {}",
                Hex(address.bus().into()),
                Hex(address.device().into()),
                address.function(),
                Hex(id.into()),
                Hex(class.into())
            );
        }
    }
    ecam
}
