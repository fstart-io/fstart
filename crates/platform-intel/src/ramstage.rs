//! Intel DRAM ramstage phases.
//!
//! The board's ramstage `main` calls the phases in order and does its own
//! work between them. Every phase is a state transition, so the order the
//! chipset needs is checked by the compiler, and tables can only be emitted
//! on a cold boot:
//!
//! ```ignore
//! let rs = Ramstage::<Board>::enter();
//! // board: route the console
//! let rs = rs.console(&CONSOLE, console_config()).memory_map();
//! let rs = rs.scan_bus();
//! // board: population policy the chipset init reads
//! let rs = rs.init_chipset();
//! // board: EC, clocks, identity
//! let rs = rs.start_cpus().verify_boot_media().init_display();
//! let rs = match rs.boot_path() {
//!     Path::Cold(rs) => rs.emit_tables(&identity, &board_acpi),
//!     Path::Resume(rs) => rs.keep_tables(),
//! };
//! // board: last word before the OS
//! rs.boot()
//! ```
//!
//! A failing phase logs and halts, or resets on S3 resume.

extern crate alloc;

use crate::boot::{install_intel_load_policy, mount_intel_ffs};
use crate::{
    IntelBoard, IntelChipsetConfig, IntelEarlyPlatform, IntelPlatform, IntelPlatformConfig, layout,
};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use fstart_core::services::memory_detect::{E820State, MemoryDetector};
use fstart_core::services::{ConsoleDevice, ServiceError};
use fstart_driver_intel::{IntelNorthbridgeDriver, IntelSouthbridgeDriver};
use fstart_log::StaticConsole;

type Nb<B> = <<B as crate::IntelBoardFacts>::Platform as IntelEarlyPlatform>::Northbridge;
type Sb<B> = <<B as crate::IntelBoardFacts>::Platform as IntelEarlyPlatform>::Southbridge;

/// Entered: the store and boot media are published; the chipset decode
/// windows are open, nothing else.
pub struct Entered;
/// The console is up and the chipset's early init is done.
pub struct Console(Output);
/// The memory map is published, cached and reserved for the firmware.
pub struct MemoryMap(Mapped);
/// PCI is enumerated and allocated, the final page tables are in.
pub struct Enumerated(Hardware);
/// The chipset devices are initialized.
pub struct Chipset(Hardware);
/// All CPUs are up and SMM is installed.
pub struct Cpus(Hardware);
/// The boot media is cached and the northbridge's stage-local state is set up.
pub struct Verified(Hardware);
/// Display init is done; everything the tables describe exists.
pub struct Displayed {
    hardware: Hardware,
    pci_display: Option<PciDisplay>,
}
/// A cold or warm boot: the tables can be built.
pub struct Cold(Displayed);
/// An S3 resume: the OS owns the tables; they must not be rebuilt.
pub struct Resume;
/// The tables are in place; the next step is the OS.
pub struct Ready(Os);

/// The console the payload inherits.
type Output = &'static dyn fstart_core::services::Console;

struct Mapped {
    console: Output,
    /// The deferred UEFI variable buffer, if the board keeps variables.
    #[cfg_attr(
        not(feature = "payload-uefi-basic"),
        expect(dead_code, reason = "only the UEFI payload writes variables")
    )]
    deferred_buffer: Option<fstart_core::layout::Region>,
}

struct Hardware {
    mapped: Mapped,
    /// Boxed, as [`Ramstage::machine`] is.
    pci: Box<fstart_pci::PciEcam>,
}

/// A PCI display its authenticated option ROM initialized.
struct PciDisplay {
    framebuffer: fstart_core::services::FramebufferInfo,
    /// The ROM for the OS driver, in the display's ACPI scope.
    aml: Vec<u8>,
}

/// How the boot ends.
enum Os {
    Payload(Displayed, Tables),
    /// At the wake vector of the suspended OS, if its tables still have one.
    Wake(Option<u32>),
}

/// What the payload learns from the tables and their store entries.
struct Tables {
    acpi: fstart_core::description::AcpiTables,
    /// How the payload enters S5, from the PM base the ACPI tables describe.
    acpi_s5: fstart_core::description::AcpiSleepControl,
    smbios: u64,
    /// Board manufacturer and product for payloads that name the board.
    mainboard: (String, String),
    /// Store entry for the coreboot table and the payload's files.
    #[cfg(feature = "payload-coreboot")]
    coreboot_window: (u64, usize),
}

/// Which way the boot ends, decided once the hardware is up.
pub enum Path<B: IntelBoard> {
    Cold(Ramstage<B, Cold>),
    Resume(Ramstage<B, Resume>),
}

/// The ramstage of an Intel board, in phase `S`, which holds what the phases
/// so far created.
pub struct Ramstage<B: IntelBoard, S = Entered> {
    /// Boxed: a phase change then moves a pointer, not the memory map.
    machine: Box<Machine<B>>,
    phase: S,
}

/// What every phase works on.
struct Machine<B: IntelBoard> {
    northbridge: Nb<B>,
    southbridge: Sb<B>,
    e820: E820State,
    /// The mapped firmware image: base and size.
    firmware: (u64, usize),
    geometry: layout::IntelBootLayout<'static>,
    /// Firmware store, reopened at entry.
    store: fstart_store::Store,
    /// S3 resume: the OS wake vector is where this boot ends, and hardware
    /// that survived in RAM must not be reinitialized blindly.
    resume: bool,
    /// The outcome of every option knob resolved so far, for the payload's
    /// settings menu.
    options: fstart_options::Report,
}

impl<B: IntelBoard> Machine<B> {
    /// Run one named step: timestamp, log, and stop the boot on failure.
    fn step<T>(
        &mut self,
        id: fstart_timestamp::Id,
        f: impl FnOnce(&mut Self) -> Result<T, ServiceError>,
    ) -> T {
        fstart_timestamp::add(id);
        let name = fstart_timestamp::name(id);
        fstart_log::info!("{} ramstage: {}", B::Platform::NAME, name);
        f(self).unwrap_or_else(|error| {
            fstart_log::error!("{} ramstage: {}: {:?}", B::Platform::NAME, name, error);
            self.fail(name)
        })
    }

    fn fail(&self, what: &str) -> ! {
        fstart_log::error!("{} ramstage: {} failed", B::Platform::NAME, what);
        if self.resume {
            fstart_log::flush();
            self.reset_system();
        }
        fstart_arch::x86::boot::halt()
    }

    fn reset_system(&self) -> ! {
        if self.resume {
            self.northbridge.prepare_resume_reset();
        }
        self.southbridge.system_reset(true)
    }

    /// Something an S3 resume needs was not retained: the OS must not be
    /// offered S3 on this boot.
    fn withhold_s3(&mut self) {
        self.northbridge.set_s3_enabled(false);
        self.southbridge.set_s3_enabled(false);
    }

    fn refresh_load_policy(&mut self) -> Result<(), ServiceError> {
        install_intel_load_policy(self.e820.entries(), self.geometry)
    }
}

impl<B: IntelBoard, S> Ramstage<B, S> {
    /// Apply the stored overrides of the board's `knobs` to `config`
    /// (`fstart_options`), before the board uses it. `check` is the whole-set
    /// validation of the consumer: if the overridden configuration fails
    /// it, `config` keeps the board's values. The knobs are shown in the
    /// payload's settings menu.
    pub fn resolve_options<C: Clone + 'static>(
        &mut self,
        knobs: &'static [fstart_options::Knob<C>],
        config: &mut C,
        check: impl FnOnce(&C) -> Result<(), &'static str>,
    ) {
        let source = crate::options::store();
        fstart_log::option::resolve_into(knobs, &source, config, &mut self.machine.options, check);
    }

    /// The board's values of `set` with the stored overrides
    /// ([`Self::resolve_options`]). The set is one of the board's
    /// [`IntelBoardFacts::OPTIONS`](crate::IntelBoardFacts::OPTIONS), so
    /// the build lists its options.
    pub fn resolve_set<C: Clone + 'static>(
        &mut self,
        set: &'static fstart_options::OptionSet<C>,
        check: impl FnOnce(&C) -> Result<(), &'static str>,
    ) -> C {
        let mut config = set.board.clone();
        self.resolve_options(set.knobs, &mut config, check);
        config
    }

    /// Stop the boot: an S3 resume resets cleanly instead of booting over the
    /// suspended OS, anything else halts.
    pub fn fail(&self, what: &str) -> ! {
        self.machine.fail(what)
    }

    /// This boot is an S3 resume.
    #[must_use]
    pub const fn is_resume(&self) -> bool {
        self.machine.resume
    }

    #[must_use]
    pub const fn northbridge(&self) -> &Nb<B> {
        &self.machine.northbridge
    }

    #[must_use]
    pub const fn southbridge(&self) -> &Sb<B> {
        &self.machine.southbridge
    }

    pub fn southbridge_mut(&mut self) -> &mut Sb<B> {
        &mut self.machine.southbridge
    }

    /// The southbridge's SMBus, for board devices on it (clock generator,
    /// EEPROM). Transfers fail while the chipset has not brought it up.
    pub fn smbus(&mut self) -> impl fstart_core::services::SmBus + '_ {
        self.machine.southbridge.smbus_mut()
    }
}

impl<B: IntelBoard> Ramstage<B, Entered> {
    /// Reopen the store, recover the boot path from the postcar stash,
    /// publish the verified boot context and open the chipset decode the
    /// console needs.
    pub fn enter() -> Self {
        let entry = fstart_timestamp::now();
        // Leave the bootblock's ROM page tables first: every walk reads
        // flash, and an AP must not depend on them. Build the low 4 GiB in
        // reserved low scratch; the memory map phase replaces them with the
        // final map. Protected-mode stages run unpaged.
        // SAFETY: PAGE_TABLES_ADDR is reserved low scratch, identity mapped
        // by the ROM tables, and the ramstage runs from DRAM below 4 GiB,
        // which the new tables map identically.
        #[cfg(target_arch = "x86_64")]
        {
            use fstart_arch::x86::boot::{PAGE_TABLES_ADDR, paging};
            let Ok(tables) = (unsafe {
                paging::IdentityTables::build_in(PAGE_TABLES_ADDR, paging::TABLE_BYTES, [])
            }) else {
                fstart_arch::x86::boot::halt()
            };
            unsafe { tables.install() };
        }
        fn halt<T>(_: ServiceError) -> T {
            fstart_arch::x86::boot::halt()
        }
        let geometry = layout::IntelBootLayout::current(2).unwrap_or_else(halt);
        let (firmware_base, firmware_size) = geometry.firmware().unwrap_or_else(halt);
        let northbridge = Nb::<B>::new_from_config(B::CONFIG.northbridge()).unwrap_or_else(halt);
        let mut southbridge =
            Sb::<B>::new_from_config(B::CONFIG.southbridge()).unwrap_or_else(halt);
        // S3 resume is bootblock policy transported through the postcar stash.
        let resume = crate::boot::handoff(firmware_base, firmware_size)
            .map(|stash| {
                stash.boot_flags & fstart_arch::x86::boot::car_teardown::BOOT_FLAG_S3_RESUME != 0
            })
            .unwrap_or_else(|_| B::Platform::reset_failed_postcar_resume());
        let store = crate::store::open(geometry).unwrap_or_else(|e| {
            if resume {
                B::Platform::reset_failed_postcar_resume();
            }
            halt(e)
        });
        crate::store::attach_timestamps(&store);
        crate::store::attach_console(&store);
        fstart_timestamp::add_at(fstart_timestamp::id::RAMSTAGE_START, entry);
        southbridge.set_resume(resume);
        if cfg!(feature = "ehci-console")
            && let Some(debug) = B::CONFIG.ehci_debug()
        {
            southbridge.set_ehci_debug(fstart_pci::devfn(debug.device, debug.function), debug.bar);
        }
        let mut machine = Box::new(Machine::<B> {
            northbridge,
            southbridge,
            e820: E820State::new(),
            firmware: (firmware_base, firmware_size),
            geometry,
            store,
            resume,
            options: fstart_options::Report::new(),
        });
        // Postcar authenticated our initialized image before entry. Mount the FFS
        // by the bounded directory reference, its verified bytes kept in RAM.
        // Drivers use the published verified asset service, not a new signature.
        machine.step(fstart_timestamp::id::IMPORT_BOOT_CONTEXT, |_| {
            mount_intel_ffs(firmware_base, firmware_size)
        });
        machine.step(fstart_timestamp::id::PRE_BUS_SCAN, |machine| {
            machine.northbridge.pre_console_init()?;
            machine.southbridge.pre_console_init()
        });
        Self {
            machine,
            phase: Entered,
        }
    }

    /// Bring up the console and the chipset's early init.
    pub fn console<C: ConsoleDevice + 'static>(
        self,
        slot: &'static StaticConsole<C>,
        config: C::Config,
    ) -> Ramstage<B, Console> {
        let Self { mut machine, .. } = self;
        let Ok(mut console) = C::new(config) else {
            machine.fail("console")
        };
        if console.init().is_err() {
            machine.fail("console");
        }
        let console = slot.install(console);
        crate::debug_console::install::<B>(true);
        // Preserve the original board-console handoff unless debug fan-out or
        // the in-memory firmware log is active. In debug or memlog builds,
        // ConsoleMux routes payload output to both the board console and the
        // attached log sinks without hiding optional EHCI input/output.
        let console: &'static dyn fstart_core::services::Console = if fstart_log::mem::is_attached()
            || cfg!(any(feature = "ehci-console", feature = "flash-console"))
        {
            &fstart_log::ConsoleMux
        } else {
            console
        };
        fstart_log::info!(
            "{} ramstage: entered ({} console ready)",
            B::Platform::NAME,
            C::NAME
        );
        crate::options::chipset_into(
            &mut machine.northbridge,
            &mut machine.southbridge,
            &mut machine.options,
        );
        let early = machine
            .northbridge
            .ramstage_early_init()
            .and_then(|()| machine.southbridge.early_init());
        if let Err(error) = early {
            fstart_log::error!("early init: {:?}", error);
            machine.fail("early init");
        }
        Ramstage {
            machine,
            phase: Console(console),
        }
    }
}

impl<B: IntelBoard> Ramstage<B, Console> {
    /// Rebuild the memory map from the chipset (DRAM was trained by the
    /// bootblock), cache it, reserve the firmware's own windows and commit a
    /// pending memory-training record.
    pub fn memory_map(self) -> Ramstage<B, MemoryMap> {
        let Self {
            mut machine,
            phase: Console(console),
        } = self;
        let detected = (|| {
            crate::memory_info::adopt(&machine.store, &mut machine.northbridge)?;
            let count = machine
                .northbridge
                .detect_memory(machine.e820.entries_mut())?;
            let total = machine.northbridge.total_ram_bytes()?;
            fstart_log::info!(
                "Detected {} MiB RAM, {} e820 entries from {}",
                total >> 20,
                count,
                B::Platform::NAME,
            );
            machine.e820.set_detected(count, total)?;
            machine.northbridge.memory_detected(&machine.e820);
            // coreboot chip_operations.init: before PCI enumeration, e.g.
            // hiding functions the board disables.
            if machine.resume {
                if !machine
                    .southbridge
                    .matches_acpi_population(crate::acpi_bars::cold_snapshot(&mut machine.store))
                {
                    return Err(ServiceError::HardwareError);
                }
            }
            machine.northbridge.chip_init()?;
            machine.southbridge.chip_init()?;
            // Cache is still off: the RAM-stage entry tore down CAR. The ranges
            // the northbridge just published are enough to restore caching now.
            // The complete solution is selected after PCI allocation.
            // SAFETY: BSP-only, after the memory map is published.
            unsafe { fstart_arch::x86::mtrr::setup_ram_wb() }
        })();
        if let Err(error) = detected {
            fstart_log::error!("memory detection: {:?}", error);
            machine.fail("memory detection");
        }
        // Reserve the firmware's own windows before any loader policy or table
        // allocation reads the map: on resume the OS may not own the bytes the
        // next boot reloads postcar and the ramstage into.
        let deferred_buffer =
            machine.step(fstart_timestamp::id::RESERVE_FIRMWARE_MEMORY, |machine| {
                crate::boot::reserve_firmware_memory(
                    &mut machine.e820,
                    machine.geometry,
                    B::FACTS.variable_storage,
                )
            });
        machine.step(
            fstart_timestamp::id::LOAD_MEMORY_POLICY,
            Machine::refresh_load_policy,
        );
        if B::FACTS.memory_cache && !machine.resume {
            machine.commit_memory_cache();
        }
        Ramstage {
            machine,
            phase: MemoryMap(Mapped {
                console,
                deferred_buffer,
            }),
        }
    }
}

impl<B: IntelBoard> Machine<B> {
    fn commit_memory_cache(&mut self) {
        fstart_timestamp::add(fstart_timestamp::id::COMMIT_MEMORY_CACHE);
        let store = &self.store;
        let persisted = crate::memory_cache::commit_pending::<B>(
            &self.northbridge,
            &self.southbridge,
            self.geometry,
            store,
        );
        use fstart_resume::stage_cache::CachedStage;
        let enabled = self.northbridge.supports_s3_replay()
            && persisted.is_ok()
            && fstart_resume::cached(store, &[CachedStage::Postcar, CachedStage::Mainstage]);
        if let Err(error) = persisted {
            fstart_log::error!(
                "memory cache: commit failed code {}; S3 withheld",
                error as u8
            );
        }
        self.northbridge.set_s3_enabled(enabled);
        self.southbridge.set_s3_enabled(enabled);
    }
}

impl<B: IntelBoard> Ramstage<B, MemoryMap> {
    /// Enumerate and allocate PCI around the chipset's fixed BARs and I/O,
    /// then switch to the final page tables and cache policy.
    pub fn scan_bus(self) -> Ramstage<B, Enumerated> {
        let Self {
            mut machine,
            phase: MemoryMap(mapped),
        } = self;
        let pci = machine.step(fstart_timestamp::id::BUS_SCAN, |machine| {
            let Machine {
                northbridge,
                southbridge,
                ..
            } = machine;
            // SAFETY: the one call, on the BSP, before the scan; no other
            // processor has started.
            unsafe { B::Platform::init_silicon(northbridge, southbridge) }?;
            let pci = machine.bus_scan()?;
            B::Platform::pci_enumerated(&mut machine.northbridge, &mut machine.southbridge)?;
            Ok(pci)
        });
        machine.step(fstart_timestamp::id::INSTALL_PAGE_TABLES, |machine| {
            machine.install_page_tables(&pci)
        });
        Ramstage {
            machine,
            phase: Enumerated(Hardware { mapped, pci }),
        }
    }
}

impl<B: IntelBoard> Machine<B> {
    fn bus_scan(&self) -> Result<Box<fstart_pci::PciEcam>, ServiceError> {
        let pci = crate::pci::allocator(
            &self.northbridge,
            &self.southbridge,
            &self.southbridge.fixed_pci_bars(),
        )
        .map_err(|_| ServiceError::HardwareError)?;
        let mut pci = Box::new(pci);
        pci.exclude_functions(self.southbridge.excluded_pci_functions().as_slice())
            .inspect_err(|error| {
                fstart_log::error!("pci: unmanaged-function exclusion failed: {:?}", error)
            })
            .map_err(|_| ServiceError::HardwareError)?;
        pci.add_hotplug_ports(B::CONFIG.pci_hotplug_ports())
            .inspect_err(|error| {
                fstart_log::error!("pci: hotplug port configuration failed: {:?}", error)
            })
            .map_err(|_| ServiceError::HardwareError)?;
        // The EHCI debug console's BAR is the allocator's like any other.
        crate::debug_console::around_pci_allocation(|| {
            pci.enumerate_and_allocate(Some(&fstart_arch::x86::Udelay))
        })
        .inspect_err(|error| fstart_log::error!("pci: EHCI debug console busy: {:?}", error))?
        .inspect_err(|error| {
            fstart_log::error!("pci: enumeration/allocation failed: {:?}", error);
        })
        .map_err(|_| ServiceError::HardwareError)?;
        Ok(pci)
    }

    fn install_page_tables(&self, pci: &fstart_pci::PciEcam) -> Result<(), ServiceError> {
        let ram = self
            .e820
            .entries()
            .iter()
            .filter(|entry| {
                entry.kind == fstart_core::services::memory_detect::E820Kind::Ram as u32
            })
            .map(|entry| (entry.addr, entry.size));
        let bars = pci
            .assigned_memory_windows()
            .map(|window| (window.base, window.size));
        // SAFETY: firmware's low-DRAM heap is identity mapped by postcar and
        // reserved by reserve_firmware_memory. Preserve the complete low map,
        // add detected high RAM and assigned BARs, and switch before AP startup.
        #[cfg(target_arch = "x86_64")]
        {
            let tables =
                unsafe { fstart_arch::x86::boot::paging::IdentityTables::build(ram.chain(bars))? };
            let base = unsafe { tables.install() };
            fstart_log::info!("paging: final DRAM identity tables at {:#x}", base);
        }
        // Protected-mode stages run unpaged.
        #[cfg(not(target_arch = "x86_64"))]
        let _ = (ram, bars);
        let wc = pci
            .prefetchable_vga_windows()
            .map(|window| (window.base, window.size))
            .collect::<Vec<_>>();
        // SAFETY: BSP-only, after allocation, before device initialization/APs.
        // Hardware RAM facts were published before e820 reservations; only
        // assigned prefetchable VGA apertures are eligible for optional WC.
        unsafe { fstart_arch::x86::mtrr::install_final_solution(&wc) }
    }
}

impl<B: IntelBoard> Ramstage<B, Enumerated> {
    /// Program the chipset's devices.
    pub fn init_chipset(self) -> Ramstage<B, Chipset> {
        let Self {
            mut machine,
            phase: Enumerated(hardware),
        } = self;
        machine.step(fstart_timestamp::id::INIT_DEVICES, |machine| {
            // coreboot sets subsystem IDs while enabling resources, before
            // init; the registers are commonly write-once.
            for entry in B::CONFIG.pci_subsystem_ids() {
                let dev = fstart_pci::ecam::EcamDevice::new(0, entry.device, entry.function);
                if dev.is_present() && !machine.southbridge.program_subsystem_id(dev, entry.id) {
                    fstart_log::error!(
                        "pci: 00:{:02x}.{} has no subsystem ID register",
                        entry.device,
                        entry.function
                    );
                }
            }
            // coreboot pci_dev_set_subsystem(): every enabled onboard function
            // gets a subsystem ID, defaulting to its own VID/DID.
            if machine.southbridge.onboard_subsystem_fallback() {
                let listed = |d: u8, f: u8| {
                    B::CONFIG
                        .pci_subsystem_ids()
                        .iter()
                        .any(|e| e.device == d && e.function == f)
                };
                for d in 0..32u8 {
                    let head = fstart_pci::ecam::EcamDevice::new(0, d, 0);
                    if !head.is_present() {
                        continue;
                    }
                    let functions = if head.is_multifunction() { 8 } else { 1 };
                    for f in 0..functions {
                        let dev = fstart_pci::ecam::EcamDevice::new(0, d, f);
                        if dev.is_present() && !listed(d, f) {
                            machine.southbridge.program_subsystem_id(dev, 0);
                        }
                    }
                }
            }
            // A suspended OS keeps the cold DSDT. Never hide Serial IO at a
            // different address; phase failure takes the cold reset path on S3.
            let store = &mut machine.store;
            let retained = match machine.southbridge.acpi_bar_snapshot() {
                Ok(bars) => crate::acpi_bars::retain(store, &bars, machine.resume)?,
                Err(e) if machine.resume => return Err(e),
                Err(e) => {
                    fstart_log::warn!("ACPI BAR snapshot failed: {:?}", e);
                    false
                }
            };
            if !retained {
                fstart_log::warn!("ACPI BAR snapshot not retained; withholding S3");
                machine.withhold_s3();
            }
            if B::Platform::IOAPIC_VIRTUAL_WIRE {
                fstart_arch::x86::lapic::Lapic::from_msr().setup_virtual_wire(false);
            }
            B::Platform::init_devices(
                &mut machine.northbridge,
                &mut machine.southbridge,
                &hardware.pci,
            )
        });
        Ramstage {
            machine,
            phase: Chipset(hardware),
        }
    }
}

impl<B: IntelBoard> Ramstage<B, Chipset> {
    /// Probe a discrete LPC/MMIO TIS TPM at [`fstart_driver_tpm::tis::BASE`],
    /// enforce S3 population retention in `TPM_STATE`, and run `Startup(Clear)`
    /// or `Startup(State)`.
    ///
    /// On S3 resume, a changed population or failed `Startup(State)` aborts
    /// resume via [`Self::fail`]. On cold boot, failures withhold S3 (and, for
    /// failed startup, omit the TPM device from ACPI) without aborting boot.
    pub fn init_tis_tpm(&mut self) -> crate::tpm::TisProbe {
        use fstart_driver_tpm::tis;

        let machine = &mut self.machine;
        let resume = machine.resume;
        // SAFETY: LPC TIS window, exclusively used by the BSP before handoff.
        let mut tis = unsafe { tis::Tis::new(tis::BASE, fstart_arch::x86::Udelay) };
        let id = tis.probe();
        if let Some(id) = id {
            fstart_log::info!(
                "TPM: {:#x}:{:#x} revision {}",
                id.vendor,
                id.device,
                id.revision
            );
        }
        let irq = id.and_then(|_| tis.irq());
        let same_tpm = crate::tpm::same_population(&mut machine.store, resume, id, irq);
        if !same_tpm {
            if resume {
                machine.fail("retained TPM identity");
            }
            fstart_log::warn!("TPM: could not retain identity; withholding S3");
            machine.withhold_s3();
        }
        let mut family = id.map(|i| i.family);
        if let Some(kind) = family {
            match fstart_driver_tpm::startup(&mut tis, kind, resume) {
                Ok(()) => {
                    if resume {
                        fstart_log::info!("TPM: S3 state restored");
                    }
                }
                Err(error) => {
                    match error {
                        fstart_driver_tpm::Error::Code(code) => {
                            fstart_log::error!(
                                "TPM: {} failed, code {:#x}",
                                if resume { "resume" } else { "startup" },
                                code
                            );
                        }
                        _ => fstart_log::error!(
                            "TPM: {} transport failed",
                            if resume { "resume" } else { "startup" }
                        ),
                    }
                    if resume {
                        machine.fail("TPM resume");
                    }
                    fstart_log::warn!("TPM: cold startup failed; withholding TPM device and S3");
                    family = None;
                    machine.withhold_s3();
                }
            }
        }
        crate::tpm::TisProbe { family, irq }
    }

    /// Bring up the APs with the CPU driver and, when the FFS carries an SMM
    /// image (`smm.bin`), relocate SMBASE, install the handler in TSEG and
    /// lock SMRAM.
    pub fn start_cpus(self) -> Ramstage<B, Cpus> {
        let Self {
            mut machine,
            phase: Chipset(hardware),
        } = self;
        let smm_image = match machine.load_smm_image() {
            Ok(image) => image,
            Err(()) => machine.fail("SMM image load"),
        };
        if init_mp::<B::Platform>(
            &machine.northbridge,
            &machine.southbridge,
            B::CONFIG.max_cpus(),
            machine.resume,
            smm_image.as_deref(),
        )
        .is_err()
        {
            machine.fail("MP init");
        }
        if machine.northbridge.post_mp_init().is_err() {
            machine.fail("northbridge post-MP init");
        }
        if machine.southbridge.post_mp_init().is_err() {
            machine.fail("southbridge post-MP init");
        }
        Ramstage {
            machine,
            phase: Cpus(hardware),
        }
    }
}

impl<B: IntelBoard> Machine<B> {
    fn load_smm_image(&mut self) -> Result<Option<Vec<u8>>, ()> {
        let Some((media, descriptor, codec)) =
            fstart_stage::ffs_asset_descriptor(fstart_core::ffs::SMM_IMAGE_ASSET)
        else {
            return Ok(None);
        };
        let footprint = fstart_resume::blob_footprint(&descriptor).map_err(|_| ())?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(footprint).map_err(|_| ())?;
        bytes.resize(footprint, 0);
        let (loaded, cached) = fstart_resume::load_blob(
            media,
            fstart_resume::stage_cache::CachedStage::Smm,
            &descriptor,
            &mut bytes,
            &mut self.store,
            self.resume,
            codec,
            &fstart_core::services::Measurement::NONE,
        )
        .map_err(|_| ())?;
        bytes.truncate(loaded);
        if !self.resume && !cached {
            self.withhold_s3();
        }
        Ok(Some(bytes))
    }
}

impl<B: IntelBoard> Ramstage<B, Cpus> {
    /// Cache the boot media and set up what later phases read from it. The
    /// FFS itself has been mounted and verified since entry.
    pub fn verify_boot_media(self) -> Ramstage<B, Verified> {
        let Self {
            mut machine,
            phase: Cpus(hardware),
        } = self;
        machine.step(fstart_timestamp::id::MOUNT_BOOT_MEDIA, |machine| {
            fstart_arch::x86::boot::enable_boot_media_rom_cache();
            if machine.resume {
                // Point the chipset back at what the cold boot published,
                // e.g. the graphics OpRegion kept in the store.
                let opregion = machine
                    .store
                    .find(fstart_store::tag::IGD_OPREGION)
                    .and_then(|entry| u32::try_from(machine.store.address(&entry)).ok());
                return machine.northbridge.resume_init(opregion);
            }
            machine.northbridge.stage_local_init()
        });
        Ramstage {
            machine,
            phase: Verified(hardware),
        }
    }
}

impl<B: IntelBoard> Ramstage<B, Verified> {
    /// The graphics OpRegion and modeset read the VBT out of the verified
    /// boot media. An S3 resume skips them: the OS driver restores the screen.
    pub fn init_display(self) -> Ramstage<B, Displayed> {
        let Self {
            mut machine,
            phase: Verified(hardware),
        } = self;
        machine.step(fstart_timestamp::id::DISPLAY_INIT, |machine| {
            if machine.resume {
                fstart_log::info!("display init skipped on S3 resume");
                return Ok(());
            }
            // The OpRegion lives in the store, which survives S3 (coreboot
            // keeps it in CBMEM).
            let store = &mut machine.store;
            machine.northbridge.post_verify_init(&mut |size| {
                let entry = store.add(fstart_store::tag::IGD_OPREGION, size, 12).ok()?;
                // SAFETY: a fresh store entry of `size` bytes, identity
                // mapped and owned by the OS once published; never handed
                // out twice.
                Some(unsafe {
                    core::slice::from_raw_parts_mut(store.address(&entry) as *mut u8, size)
                })
            })
        });
        Ramstage {
            machine,
            phase: Displayed {
                hardware,
                pci_display: None,
            },
        }
    }
}

impl<B: IntelBoard> Ramstage<B, Displayed> {
    /// POST an optional discrete display through the shared VBIOS executor.
    /// The board supplies its vendor and existing ACPI companion scope. Assets
    /// are authenticated FFS files named `pciVVVV,DDDD.rom`. An absent GPU or
    /// missing ROM leaves a headless boot; a failed POST is never retried.
    #[cfg(target_arch = "x86_64")]
    pub fn init_pci_display(mut self, vendor: u16, scope: fstart_acpi::AcpiPath) -> Self {
        if self.machine.resume {
            return self;
        }
        let pci = &self.phase.hardware.pci;
        self.phase.pci_display = self.machine.step(fstart_timestamp::id::DISPLAY_INIT, |_| {
            let Some(address) = pci.devices().find(|&address| {
                pci.device(address)
                    .is_some_and(|d| d.vendor_id() == vendor && d.read8(0x0b) == 3)
            }) else {
                return Ok(None);
            };
            let device = pci.device(address).ok_or(ServiceError::NotInitialized)?;
            let name = alloc::format!("pci{:04x},{:04x}.rom", vendor, device.device_id());
            let Some(rom) = fstart_core::services::ffs_context::read_verified_asset(&name) else {
                fstart_log::error!(
                    "display: missing authenticated {} (headless)",
                    name.as_str()
                );
                return Ok(None);
            };
            let windows: Vec<_> = pci
                .assigned_memory_bars()
                .filter(|(a, _)| *a == address)
                .map(|(_, window)| window)
                .collect();
            // SAFETY: verified ROM, BSP ownership, allocated identity-mapped BARs.
            let display = unsafe {
                fstart_driver_vbios::initialize(
                    pci,
                    address,
                    rom,
                    device.device_id(),
                    &windows,
                    &fstart_arch::x86::Udelay,
                )
            }
            .map_err(|error| {
                fstart_log::error!("display: VBIOS {}", error.name());
                ServiceError::HardwareError
            })?;
            let rom = fstart_acpi::video::rom_aml(&display.rom)
                .map_err(|_| ServiceError::HardwareError)?;
            let aml = fstart_acpi::aml_linker::scope_vec(scope.as_str(), &rom)
                .map_err(|_| ServiceError::HardwareError)?;
            Ok(Some(PciDisplay {
                framebuffer: display.framebuffer,
                aml,
            }))
        });
        self
    }

    /// Cold boots build tables; S3 resumes keep the ones the OS owns.
    pub fn boot_path(self) -> Path<B> {
        let Self { machine, phase } = self;
        if machine.resume {
            Path::Resume(Ramstage {
                machine,
                phase: Resume,
            })
        } else {
            Path::Cold(Ramstage {
                machine,
                phase: Cold(phase),
            })
        }
    }
}

impl<B: IntelBoard> Ramstage<B, Cold> {
    /// Build ACPI and SMBIOS from the chipset, the board's `identity` and the
    /// board's ACPI device, then seal the store. The board finds the chipset
    /// devices it attaches to through its platform's
    /// [`PcNamespace`](fstart_acpi::PcNamespace).
    pub fn emit_tables(
        self,
        identity: &crate::tables::SmbiosIdentity<'_>,
        board: &impl fstart_acpi::device::AcpiDevice<Config = ()>,
    ) -> Ramstage<B, Ready> {
        self.emit_tables_with_onboard(identity, board, &[])
    }

    /// Like [`Self::emit_tables`], plus board-defined SMBIOS Type 41 records.
    pub fn emit_tables_with_onboard(
        self,
        identity: &crate::tables::SmbiosIdentity<'_>,
        board: &impl fstart_acpi::device::AcpiDevice<Config = ()>,
        extra_onboard: &[crate::tables::ExtraOnboardDevice<'_>],
    ) -> Ramstage<B, Ready> {
        let Self {
            mut machine,
            phase: Cold(displayed),
        } = self;
        machine.step(fstart_timestamp::id::FINALIZE, |machine| {
            machine.northbridge.finalize_init()
        });
        let tables = machine.step(fstart_timestamp::id::EMIT_TABLES, |machine| {
            let pci = &displayed.hardware.pci;
            let video = displayed.pci_display.as_ref();
            let (acpi, acpi_s5) =
                machine.emit_acpi(pci, board, video.map_or(&[], |display| &display.aml))?;
            Ok(Tables {
                acpi,
                acpi_s5,
                smbios: machine.emit_smbios(pci, identity, extra_onboard)?,
                mainboard: (identity.bb_manufacturer.into(), identity.bb_product.into()),
                #[cfg(feature = "payload-coreboot")]
                coreboot_window: machine.reserve_coreboot_window()?,
            })
        });
        // Nothing is added to the store after the tables; a resume reuses it.
        machine.step(fstart_timestamp::id::SEAL_STORE, Machine::seal_store);
        // Table allocation changes the memory map; payload loads must respect it.
        machine.step(
            fstart_timestamp::id::LOAD_MEMORY_POLICY,
            Machine::refresh_load_policy,
        );
        Ramstage {
            machine,
            phase: Ready(Os::Payload(displayed, tables)),
        }
    }
}

impl<B: IntelBoard> Machine<B> {
    fn emit_acpi(
        &mut self,
        pci: &fstart_pci::PciEcam,
        board: &impl fstart_acpi::device::AcpiDevice<Config = ()>,
        video: &[u8],
    ) -> Result<
        (
            fstart_core::description::AcpiTables,
            fstart_core::description::AcpiSleepControl,
        ),
        ServiceError,
    > {
        use fstart_acpi::platform::X86PlatformProvider;
        let mut x86 = self
            .southbridge
            .x86_platform_config(u32::from(fstart_arch::x86::mp::online_cpus()));
        // CPU ordinals are not LAPIC IDs. MP recorded each responding CPU's
        // hardware ID, including holes in Arrandale's APIC numbering.
        x86.apic_ids = fstart_arch::x86::mp::online_apic_ids().collect();
        // Cores before their second threads, so that an OS numbers them that
        // way; the APs checked in at random.
        x86.apic_ids
            .sort_unstable_by_key(|id| (fstart_arch::x86::mp::thread_of(*id), *id));
        x86.ioapics.extend(self.northbridge.io_apics());
        for (uid, apic_id) in x86.apic_ids.iter().enumerate() {
            fstart_log::info!("ACPI: CPU {} LAPIC ID {}", uid, apic_id);
        }
        // The payload's S5 path uses the PM1 control port these tables
        // describe; record it now rather than ask the finalized chipset again.
        let s5 = fstart_core::description::AcpiSleepControl::new(
            x86.pmbase + fstart_driver_intel::southbridge::pmio_ich::PM1_CNT,
            fstart_driver_intel::southbridge::pmio_ich::S5_SLEEP_TYPE,
        );
        let platform = fstart_acpi::platform::PlatformConfig::X86(x86);
        let (northbridge, southbridge) = (&self.northbridge, &self.southbridge);
        // What the OS is told about the root bridges is what the allocator
        // was given.
        let tables = crate::acpi::collect(northbridge, southbridge, pci.roots(), board, video)
            .map_err(|_| ServiceError::HardwareError)?;
        let store = &mut self.store;
        let acpi = crate::tables::prepare_acpi(
            store,
            &platform,
            &tables.dsdt,
            tables.extra,
            fstart_acpi::flog::build_reserved(),
        )
        .map_err(|_| ServiceError::HardwareError)?;
        Ok((acpi, s5))
    }

    fn emit_smbios(
        &mut self,
        pci: &fstart_pci::PciEcam,
        identity: &crate::tables::SmbiosIdentity<'_>,
        extra_onboard: &[crate::tables::ExtraOnboardDevice<'_>],
    ) -> Result<u64, ServiceError> {
        let store = &mut self.store;
        let handed_on = crate::memory_info::read(store);
        let inventory = self.northbridge.memory_inventory();
        let memory = (inventory.as_ref().map(|inventory| inventory.array()))
            .or_else(|| handed_on.as_ref().map(Into::into));
        // The board attaches its devices to physical root ports.
        let mut ports = [None; 8];
        for (port, attached) in (0u8..).zip(B::CONFIG.pcie_attached()) {
            if let Some(function) = self.southbridge.root_port_function(port) {
                ports[usize::from(function)] = *attached;
            }
        }
        let runtime = crate::tables::SmbiosRuntime {
            rom_size: B::FACTS.flash_size,
            memory,
            memory_slots: B::CONFIG.memory_slots(),
            pci: Some(pci),
            ports: &ports,
            extra_onboard,
        };
        crate::tables::prepare_smbios(store, &self.e820, identity, &runtime)
    }

    /// Filled at payload launch; sized and reserved now, before sealing.
    #[cfg(feature = "payload-coreboot")]
    fn reserve_coreboot_window(&mut self) -> Result<(u64, usize), ServiceError> {
        let size = fstart_payload::coreboot::window_size().ok_or(ServiceError::NotInitialized)?;
        let entry = (self.store.add(fstart_store::tag::COREBOOT, size, 12))
            .map_err(|_| ServiceError::InvalidParam)?;
        Ok((self.store.address(&entry) as u64, size))
    }

    fn seal_store(&mut self) -> Result<(), ServiceError> {
        let store = &mut self.store;
        crate::store::seal(store, &mut self.e820, self.geometry)?;
        // ACPI tables, FACS included, must survive S3: keep them as NVS.
        if let Some(acpi) = store.find(fstart_store::tag::ACPI) {
            self.e820.set_range_kind(
                store.address(&acpi) as u64,
                (acpi.len() as u64).next_multiple_of(0x1000),
                fstart_core::services::memory_detect::E820Kind::Nvs,
            )?;
        }
        Ok(())
    }
}

impl<B: IntelBoard> Ramstage<B, Resume> {
    /// Recover the OS wake vector from the surviving FACS. The suspended OS
    /// owns the live tables; rebuilding them would overwrite its memory.
    pub fn keep_tables(self) -> Ramstage<B, Ready> {
        let Self { mut machine, .. } = self;
        let e820 = machine.e820.entries();
        let store = &machine.store;
        let acpi = (store.find(fstart_store::tag::ACPI))
            .map(|entry| (store.address(&entry) as u64, entry.len() as u64));
        let vector = acpi
            .and_then(|(rsdp_addr, _)| {
                fstart_acpi::platform::x86::wake::find_wakeup_vector_at_rsdp(
                    rsdp_addr,
                    |addr, size| crate::tables::wake_readable(e820, acpi, addr, size),
                )
            })
            .or_else(|| {
                fstart_acpi::platform::x86::wake::find_wakeup_vector(|addr, size| {
                    crate::tables::wake_readable(e820, acpi, addr, size)
                })
            });
        machine.step(
            fstart_timestamp::id::LOAD_MEMORY_POLICY,
            Machine::refresh_load_policy,
        );
        Ramstage {
            machine,
            phase: Ready(Os::Wake(vector)),
        }
    }
}

impl<B: IntelBoard> Ramstage<B, Ready> {
    /// Lock down the chipset, quiesce the CPUs and leave: to the OS wake
    /// vector on S3 resume, to the payload otherwise.
    pub fn boot(self) -> ! {
        let Self {
            mut machine,
            phase: Ready(os),
        } = self;
        machine.step(fstart_timestamp::id::FINALIZE, |machine| {
            // A cold boot locked the northbridge before the tables.
            if matches!(os, Os::Wake(_)) {
                machine.northbridge.finalize_init()?;
            }
            machine.southbridge.finalize_init()
        });
        // mp_init leaves APs polling firmware mailboxes. Stop that activity before
        // either payload or S3-resume ownership is transferred to the OS.
        if !fstart_arch::x86::mp::park_aps_for_payload() {
            fstart_log::error!(
                "{}: failed to quiesce APs for OS handoff; resetting",
                B::Platform::NAME
            );
            fstart_log::flush();
            machine.reset_system();
        }
        let (displayed, tables) = match os {
            Os::Payload(displayed, tables) => (displayed, tables),
            Os::Wake(Some(vector)) => {
                fstart_log::info!("resuming OS at wake vector {:#x}", vector);
                fstart_log::flush();
                fstart_arch::x86::boot::s3_wake::jump_to_wakeup_vector(vector);
            }
            Os::Wake(None) => {
                // No valid vector means the surviving tables are unusable;
                // come up cleanly instead of booting over the suspended OS.
                fstart_log::error!("S3 resume without a wake vector, resetting");
                fstart_log::flush();
                machine.reset_system();
            }
        };
        // SAFETY: the devices are initialized, and the others were parked above.
        let left = unsafe {
            B::Platform::leave_firmware(&mut machine.northbridge, &mut machine.southbridge)
        };
        if let Err(error) = left {
            fstart_log::error!("{} ramstage: {:?}", B::Platform::NAME, error);
            machine.fail("the last silicon init");
        }
        fstart_timestamp::add(fstart_timestamp::id::LOAD_PAYLOAD);
        machine.hand_off(&displayed, &tables)
    }
}

impl<B: IntelBoard> Machine<B> {
    /// Describe the machine to the build's payload launcher and boot it.
    fn hand_off(&self, displayed: &Displayed, tables: &Tables) -> ! {
        use fstart_payload::{Description, Handoff, Placement, Range};
        let (firmware_base, firmware_size) = self.firmware;
        let Hardware { mapped, pci } = &displayed.hardware;
        // ACPI, SMBIOS and the coreboot window all live in the store.
        let store = [Range::new(
            self.store.base() as u64,
            self.store.used() as u64,
        )];
        let mut description = Description::new(
            self.e820.entries(),
            Range::new(firmware_base, firmware_size as u64),
        );
        description.console = Some(mapped.console);
        // The payload is told about the buses of all root bridges, which are in
        // one segment.
        let segment = (pci.roots().iter())
            .map(|root| root.info())
            .reduce(|all, root| fstart_pci::PciRootInfo {
                bus_start: all.bus_start.min(root.bus_start),
                bus_end: all.bus_end.max(root.bus_end),
                ..all
            });
        description.pci_roots = segment.as_slice();
        description.framebuffer = (displayed.pci_display.as_ref())
            .map(|display| display.framebuffer)
            .or_else(|| self.northbridge.framebuffer_info());
        description.acpi = Some(tables.acpi);
        description.acpi_s5 = core::slice::from_ref(&tables.acpi_s5);
        description.smbios = Some(tables.smbios);
        description.mainboard = (&tables.mainboard.0, &tables.mainboard.1);
        description.tables = &store;
        let placement = Placement {
            // SAFETY: the northbridge opened the PAM shadow at early init and
            // nothing of the firmware lives in it; the window is a sealed,
            // reserved store entry.
            #[cfg(feature = "payload-coreboot")]
            coreboot_window: Some(unsafe {
                let (base, size) = tables.coreboot_window;
                fstart_payload::coreboot::Window::new(base, size)
            }),
            ..Placement::default()
        };
        #[cfg_attr(
            not(feature = "payload-uefi-basic"),
            expect(
                unused_mut,
                reason = "only the UEFI launcher's settings change the handoff"
            )
        )]
        let mut handoff = Handoff::new(description, placement);
        // CrabEFI shows the options in its menu and writes them to CMOS.
        #[cfg(feature = "payload-uefi-basic")]
        {
            if B::FACTS.uefi_usb_on_demand {
                handoff.uefi.boot_policy.usb_init = fstart_payload::crabefi::UsbInit::OnDemand;
            }
            handoff.uefi.settings = Some(fstart_payload::crabefi::settings::FirmwareSettings {
                cfr: fstart_options::cfr::encode(&self.options),
                cmos: Some(crate::options::store()),
            });
            if let Some(relative_offset) = B::FACTS.varstore_offset() {
                if let Some(storage) = open_variable_storage::<B>(relative_offset) {
                    use spin::mutex::{SpinMutex, SpinMutexGuard};
                    // Taken for good: CrabEFI takes exclusive ownership of the
                    // bounded variable store extent.
                    static STORAGE: SpinMutex<
                        Option<
                            fstart_payload::crabefi::settings::FlashStorage<
                                fstart_driver_intel::southbridge::spi::CacheSpi,
                            >,
                        >,
                    > = SpinMutex::new(None);
                    let slot = SpinMutexGuard::leak(STORAGE.lock());
                    *slot = Some(storage);
                    handoff.uefi.variable_storage = slot
                        .as_mut()
                        .map(|s| s as &mut dyn fstart_payload::crabefi::StorageBackend);
                    if let Some(deferred) = mapped.deferred_buffer {
                        handoff.uefi.deferred_buffer =
                            Some(Range::new(deferred.base, deferred.size));
                        if B::Platform::RETAINING_WARM_RESET {
                            use fstart_payload::crabefi::{RuntimeResetConfig, reset_mechanism};
                            handoff.uefi.runtime_reset = Some(RuntimeResetConfig {
                                mechanism: reset_mechanism::X86_CF9_INIT,
                                reserved: 0,
                                io_or_mmio_base: 0xcf9,
                            });
                        }
                    }
                }
            }
        }
        fstart_payload::boot(handoff)
    }
}

#[cfg(feature = "payload-uefi-basic")]
fn open_variable_storage<B: IntelBoard>(
    relative_offset: u32,
) -> Option<
    fstart_payload::crabefi::settings::FlashStorage<
        fstart_driver_intel::southbridge::spi::CacheSpi,
    >,
> {
    use fstart_driver_intel::southbridge::spi::{CacheSpi, FlashExtent};
    let size = crate::facts::VARSTORE_SIZE;
    if !fstart_stage::ffs::mounted()
        .is_some_and(|ffs| ffs.has_raw_region("varstore", relative_offset, size, 0xff))
    {
        fstart_log::warn!("varstore: directory reservation mismatch, variables are volatile");
        return None;
    }
    let bios_offset = match B::FACTS.flash {
        fstart_core::FlashLayout::IntelIfd(layout) => layout.bios_region()?.offset,
        fstart_core::FlashLayout::X86Legacy(_) => 0,
    };
    let extent = FlashExtent {
        offset: bios_offset.checked_add(relative_offset)?,
        size,
        chip_size: B::FACTS.flash_size,
    };
    // SAFETY: ramstage executes from RAM and `varstore` was verified against
    // the authenticated directory reservation above.
    let flash = match unsafe { CacheSpi::new(extent) } {
        Ok(flash) => flash,
        Err(error) => {
            fstart_log::warn!(
                "varstore: SPI controller unavailable ({:?}), variables are volatile",
                error
            );
            return None;
        }
    };
    let writable = flash.writable();
    Some(fstart_payload::crabefi::settings::FlashStorage::new(
        flash,
        size,
        CacheSpi::ERASE_SIZE,
        writable,
    ))
}

fn init_mp<P: IntelEarlyPlatform>(
    northbridge: &P::Northbridge,
    southbridge: &P::Southbridge,
    max_cpus: u16,
    resume: bool,
    smm_image: Option<&[u8]>,
) -> Result<(), ServiceError> {
    // APs must run the same updated microcode as the BSP, whose update
    // happens in pre-CAR assembly; the blob sits in boot flash.
    let cpu = P::cpu_driver(fstart_stage::microcode_blob(), northbridge, southbridge);
    let drivers: [&dyn fstart_arch::x86::mp::CpuDriver; 1] = [&cpu];
    // The CPU model reports the threads of every socket, or on one-socket ones
    // its enabled threads when CPUID cannot (coreboot model_2065x
    // get_cpu_count()); otherwise CPUID's package-local count is used, as
    // in model_1067x. Multi-socket platforms need system-wide discovery.
    let num_cpus = fstart_arch::x86::mp::CpuDriver::logical_cpu_count(&cpu).unwrap_or_else(|| {
        let (_, ebx, _, _) = fstart_arch::x86::cpuid(1);
        (((ebx >> 16) & 0xff) as u16).max(1)
    });
    use fstart_arch::x86::cpu::intel::smm::{IntelSmm, IntelSmmError};
    use fstart_arch::x86::mp::{MpConfig, MpError, MpHandle, mp_init_with_setup};
    let config = MpConfig {
        cpu_drivers: &drivers,
        num_cpus,
        max_cpus,
    };
    let smm = IntelSmm::new(P::NAME, northbridge, southbridge, &cpu, resume);
    let mut relocated = None;
    let report = |e: IntelSmmError| {
        fstart_log::error!("{} SMM installation failed: {}", P::NAME, e.name());
        ServiceError::HardwareError
    };
    let mut relocate = |mp: &MpHandle| {
        relocated = match smm_image.map(|image| smm.relocate(mp, image)).transpose() {
            Ok(rel) => rel,
            Err(IntelSmmError::SmramOpenFailed)
                if P::RETAINING_WARM_RESET
                    && fstart_arch::x86::cpu::intel::smm::SmramControl::smram_lock(northbridge) =>
            {
                fstart_log::info!(
                    "{} SMM: TSEG already closed/locked across CPU-only reset; keeping retained handler",
                    P::NAME
                );
                None
            }
            Err(e) => return Err(report(e)),
        };
        Ok(())
    };
    let mp = if P::RELOCATE_BEFORE_CPU_INIT {
        mp_init_with_setup(&config, !P::IOAPIC_VIRTUAL_WIRE, |mp| {
            relocate(mp).map_err(|_: ServiceError| MpError::PlatformSetupFailed)
        })
        .map_err(|_| ServiceError::HardwareError)?
    } else {
        let mp = fstart_arch::x86::mp::mp_init(&config, !P::IOAPIC_VIRTUAL_WIRE)
            .map_err(|_| ServiceError::HardwareError)?;
        relocate(&mp)?;
        mp
    };
    if let Some(handler) = relocated {
        handler.activate(&mp).map_err(report)?;
    }
    Ok(())
}
