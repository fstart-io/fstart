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
    IntelBoard, IntelChipsetConfig, IntelEarlyPlatform, IntelPlatform, IntelPlatformConfig,
    IntelRamstageBoard, IntelRamstagePlatform, layout,
};
use alloc::string::String;
use alloc::vec::Vec;
use core::marker::PhantomData;
use fstart_core::services::memory_detect::{E820Entry, MemoryDetector};
use fstart_core::services::{ConsoleDevice, ServiceError, UartPort};
use fstart_driver_intel::{IntelNorthbridgeDriver, IntelSouthbridgeDriver};
use fstart_log::StaticConsole;

type Nb<B> = <<B as crate::IntelBoardFacts>::Platform as IntelEarlyPlatform>::Northbridge;
type Sb<B> = <<B as crate::IntelBoardFacts>::Platform as IntelEarlyPlatform>::Southbridge;

/// Entered: the store and boot media are published; the chipset decode
/// windows are open, nothing else.
#[derive(Default)]
pub struct Entered;
/// The console is up and the chipset's early init is done.
#[derive(Default)]
pub struct Console;
/// The memory map is published, cached and reserved for the firmware.
#[derive(Default)]
pub struct MemoryMap;
/// PCI is enumerated and allocated, the final page tables are in.
#[derive(Default)]
pub struct Enumerated;
/// The chipset devices are initialized.
#[derive(Default)]
pub struct Chipset;
/// APs are started and SMM is relocated before `FspSiliconInit`; permanent SMIs
/// stay quiesced until [`Ramstage::activate_cpus`].
pub struct Early<S, E> {
    mp: fstart_arch::x86::mp::MpHandle,
    relocated: Option<fstart_arch::x86::cpu::intel::smm::RelocatedSmm<E>>,
    _phase: PhantomData<S>,
}

impl<S, E> Early<S, E> {
    fn new(
        mp: fstart_arch::x86::mp::MpHandle,
        relocated: Option<fstart_arch::x86::cpu::intel::smm::RelocatedSmm<E>>,
    ) -> Self {
        Self {
            mp,
            relocated,
            _phase: PhantomData,
        }
    }

    fn advance<T>(self) -> Early<T, E> {
        Early::new(self.mp, self.relocated)
    }
}
/// All CPUs are up and SMM is installed.
#[derive(Default)]
pub struct Cpus;
/// The boot media is cached and the northbridge's stage-local state is set up.
#[derive(Default)]
pub struct Verified;
/// Display init is done; everything the tables describe exists.
#[derive(Default)]
pub struct Displayed;
/// A cold or warm boot: the tables can be built.
#[derive(Default)]
pub struct Cold;
/// An S3 resume: the OS owns the tables; they must not be rebuilt.
#[derive(Default)]
pub struct Resume;
/// The tables are in place; the next step is the OS.
#[derive(Default)]
pub struct Ready;

/// Which way the boot ends, decided once the hardware is up.
pub enum Path<B: IntelRamstageBoard> {
    Cold(Ramstage<B, Cold>),
    Resume(Ramstage<B, Resume>),
}

/// The ramstage of an Intel board, in phase `S`.
pub struct Ramstage<B: IntelBoard, S = Entered> {
    northbridge: Nb<B>,
    southbridge: Sb<B>,
    /// Constructed when the ramstage reaches bus scanning.
    pci: Option<fstart_pci::PciEcam>,
    console: Option<&'static dyn fstart_core::services::Console>,
    uart: Option<UartPort>,
    ctx: MainstageCtx,
    geometry: layout::IntelBootLayout<'static>,
    /// Firmware store, reopened at entry.
    store: fstart_store::Store,
    /// Store entry for the coreboot table and the payload's files.
    #[cfg(feature = "payload-coreboot")]
    coreboot_window: Option<(u64, usize)>,
    /// Board manufacturer and product for payloads that name the board.
    mainboard: (String, String),
    /// S3 resume: the OS wake vector is where this boot ends, and hardware
    /// that survived in RAM must not be reinitialized blindly.
    resume: bool,
    wake_vector: Option<u32>,
    /// How the payload enters S5, from the PM base the ACPI tables describe.
    acpi_s5: Option<fstart_core::description::AcpiSleepControl>,
    /// The outcome of every option knob resolved so far, for the payload's
    /// settings menu.
    options: fstart_options::Report,
    /// Optional PCI display initialized by its authenticated option ROM.
    pci_framebuffer: Option<fstart_core::services::FramebufferInfo>,
    /// Deferred UEFI variable buffer, `Some` only when `reserve_firmware_memory`
    /// actually reserved it out of detected RAM.
    deferred_buffer: Option<fstart_core::layout::Region>,
    video_aml: Vec<u8>,
    state: S,
    _board: PhantomData<B>,
}

impl<B: IntelBoard, S> Ramstage<B, S> {
    fn transition<T>(self, state: T) -> (S, Ramstage<B, T>) {
        (
            self.state,
            Ramstage {
                northbridge: self.northbridge,
                southbridge: self.southbridge,
                pci: self.pci,
                console: self.console,
                uart: self.uart,
                ctx: self.ctx,
                geometry: self.geometry,
                store: self.store,
                #[cfg(feature = "payload-coreboot")]
                coreboot_window: self.coreboot_window,
                mainboard: self.mainboard,
                resume: self.resume,
                wake_vector: self.wake_vector,
                acpi_s5: self.acpi_s5,
                options: self.options,
                pci_framebuffer: self.pci_framebuffer,
                deferred_buffer: self.deferred_buffer,
                video_aml: self.video_aml,
                state,
                _board: PhantomData,
            },
        )
    }

    fn into<T: Default>(self) -> Ramstage<B, T> {
        self.transition(T::default()).1
    }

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
        fstart_log::option::resolve_into(knobs, &source, config, &mut self.options, check);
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

    /// Run one named phase: timestamp, log, and stop the boot on failure.
    fn phase(
        &mut self,
        id: fstart_timestamp::Id,
        f: impl FnOnce(&mut Self) -> Result<(), ServiceError>,
    ) {
        fstart_timestamp::add(id);
        let name = fstart_timestamp::name(id);
        fstart_log::info!("{} ramstage: {}", B::Platform::NAME, name);
        if let Err(error) = f(self) {
            fstart_log::error!("{} ramstage: {}: {:?}", B::Platform::NAME, name, error);
            self.fail(name);
        }
    }

    /// Stop the boot: an S3 resume resets cleanly instead of booting over the
    /// suspended OS, anything else halts.
    pub fn fail(&self, what: &str) -> ! {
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

    /// This boot is an S3 resume.
    #[must_use]
    pub const fn is_resume(&self) -> bool {
        self.resume
    }

    #[must_use]
    pub const fn northbridge(&self) -> &Nb<B> {
        &self.northbridge
    }

    #[must_use]
    pub const fn southbridge(&self) -> &Sb<B> {
        &self.southbridge
    }

    pub fn southbridge_mut(&mut self) -> &mut Sb<B> {
        &mut self.southbridge
    }

    /// The southbridge's SMBus, for board devices on it (clock generator,
    /// EEPROM). Transfers fail while the chipset has not brought it up.
    pub fn smbus(&mut self) -> impl fstart_core::services::SmBus + '_ {
        self.southbridge.smbus_mut()
    }

    #[must_use]
    pub const fn ctx(&self) -> &MainstageCtx {
        &self.ctx
    }

    #[must_use]
    pub fn e820(&self) -> &[E820Entry] {
        self.ctx.e820()
    }

    #[must_use]
    pub const fn acpi_rsdp(&self) -> Option<u64> {
        self.ctx.acpi_rsdp()
    }

    fn refresh_load_policy(&mut self) -> Result<(), ServiceError> {
        install_intel_load_policy(self.ctx.e820(), self.geometry)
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
        let mut rs = Self {
            northbridge,
            southbridge,
            pci: None,
            console: None,
            uart: None,
            ctx: MainstageCtx::new(firmware_base, firmware_size),
            geometry,
            store,
            #[cfg(feature = "payload-coreboot")]
            coreboot_window: None,
            mainboard: (String::new(), String::new()),
            resume,
            wake_vector: None,
            acpi_s5: None,
            options: fstart_options::Report::new(),
            pci_framebuffer: None,
            deferred_buffer: None,
            video_aml: Vec::new(),
            state: Entered,
            _board: PhantomData,
        };
        // Postcar authenticated our initialized image before entry. Mount the FFS
        // by the bounded directory reference, its verified bytes kept in RAM.
        // Drivers use the published verified asset service, not a new signature.
        rs.phase(fstart_timestamp::id::IMPORT_BOOT_CONTEXT, |_| {
            mount_intel_ffs(firmware_base, firmware_size)
        });
        rs.phase(fstart_timestamp::id::PRE_BUS_SCAN, |rs| {
            rs.northbridge.pre_console_init()?;
            rs.southbridge.pre_console_init()
        });
        rs
    }

    /// Bring up the console and the chipset's early init.
    pub fn console<C: ConsoleDevice + 'static>(
        mut self,
        slot: &'static StaticConsole<C>,
        config: C::Config,
    ) -> Ramstage<B, Console> {
        let Ok(mut console) = C::new(config) else {
            fstart_arch::x86::boot::halt()
        };
        if console.init().is_err() {
            fstart_arch::x86::boot::halt()
        }
        let console = slot.install(console);
        crate::debug_console::install::<B>(true);
        self.uart = console.uart_port();
        // Preserve the original board-console handoff unless debug fan-out or
        // the in-memory firmware log is active. In debug or memlog builds,
        // ConsoleMux routes payload output to both the board console and the
        // attached log sinks without hiding optional EHCI input/output.
        self.console = if fstart_log::mem::is_attached()
            || cfg!(any(feature = "ehci-console", feature = "flash-console"))
        {
            Some(&fstart_log::ConsoleMux)
        } else {
            Some(console)
        };
        fstart_log::info!(
            "{} ramstage: entered ({} console ready)",
            B::Platform::NAME,
            C::NAME
        );
        crate::options::chipset_into(
            &mut self.northbridge,
            &mut self.southbridge,
            &mut self.options,
        );
        let early = self
            .northbridge
            .ramstage_early_init()
            .and_then(|()| self.southbridge.early_init());
        if let Err(error) = early {
            fstart_log::error!("early init: {:?}", error);
            self.fail("early init");
        }
        self.into()
    }
}

impl<B: IntelBoard> Ramstage<B, Console> {
    /// Rebuild the memory map from the chipset (DRAM was trained by the
    /// bootblock), cache it, reserve the firmware's own windows and commit a
    /// pending memory-training record.
    pub fn memory_map(mut self) -> Ramstage<B, MemoryMap> {
        let detected = (|| {
            crate::memory_info::adopt(&self.store, &mut self.northbridge)?;
            let count = self
                .northbridge
                .detect_memory(self.ctx.e820_state_mut().entries_mut())?;
            let total = self.northbridge.total_ram_bytes()?;
            fstart_log::info!(
                "Detected {} MiB RAM, {} e820 entries from {}",
                total >> 20,
                count,
                B::Platform::NAME,
            );
            self.ctx.e820_state_mut().set_detected(count, total)?;
            self.northbridge.memory_detected(self.ctx.e820_state());
            // coreboot chip_operations.init: before PCI enumeration, e.g.
            // hiding functions the board disables.
            if self.resume {
                if !self
                    .southbridge
                    .matches_acpi_population(crate::acpi_bars::cold_snapshot(&mut self.store))
                {
                    return Err(ServiceError::HardwareError);
                }
            }
            self.northbridge.chip_init()?;
            self.southbridge.chip_init()?;
            // Cache is still off: the RAM-stage entry tore down CAR. The ranges
            // the northbridge just published are enough to restore caching now.
            // The complete solution is selected after PCI allocation.
            // SAFETY: BSP-only, after the memory map is published.
            unsafe { fstart_arch::x86::mtrr::setup_ram_wb() }
        })();
        if let Err(error) = detected {
            fstart_log::error!("memory detection: {:?}", error);
            self.fail("memory detection");
        }
        // Reserve the firmware's own windows before any loader policy or table
        // allocation reads the map: on resume the OS may not own the bytes the
        // next boot reloads postcar and the ramstage into.
        self.phase(fstart_timestamp::id::RESERVE_FIRMWARE_MEMORY, |rs| {
            rs.deferred_buffer = crate::boot::reserve_firmware_memory(
                rs.ctx.e820_state_mut(),
                rs.geometry,
                B::FACTS.variable_storage,
            )?;
            Ok(())
        });
        self.phase(
            fstart_timestamp::id::LOAD_MEMORY_POLICY,
            Self::refresh_load_policy,
        );
        if B::FACTS.memory_cache && !self.resume {
            self.commit_memory_cache();
        }
        self.into()
    }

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

impl<B: IntelBoard, S> Ramstage<B, S> {
    fn bus_scan(&mut self) -> Result<(), ServiceError> {
        let mut pci = crate::pci::allocator(
            &self.northbridge,
            &self.southbridge,
            &self.southbridge.fixed_pci_bars(),
        )
        .map_err(|_| ServiceError::HardwareError)?;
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
        let pci = self.pci.insert(pci);
        // The EHCI debug console's BAR is the allocator's like any other.
        crate::debug_console::around_pci_allocation(|| {
            pci.enumerate_and_allocate(Some(&fstart_arch::x86::Udelay))
        })
        .inspect_err(|error| fstart_log::error!("pci: EHCI debug console busy: {:?}", error))?
        .inspect_err(|error| {
            fstart_log::error!("pci: enumeration/allocation failed: {:?}", error);
        })
        .map_err(|_| ServiceError::HardwareError)
    }

    fn scan_bus_inner(&mut self) -> Result<(), ServiceError> {
        B::Platform::init_silicon(&mut self.northbridge, &mut self.southbridge)?;
        self.bus_scan()?;
        B::Platform::pci_enumerated(&mut self.northbridge)
    }

    fn build_final_page_tables(&mut self) -> Result<Vec<(u64, u64)>, ServiceError> {
        let pci = self.pci.as_ref().ok_or(ServiceError::NotInitialized)?;
        let ram = self
            .ctx
            .e820()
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
        // add detected high RAM and assigned BARs.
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
        Ok(pci
            .prefetchable_vga_windows()
            .map(|window| (window.base, window.size))
            .collect::<Vec<_>>())
    }

    fn install_page_tables(&mut self) -> Result<(), ServiceError> {
        let wc = self.build_final_page_tables()?;
        // SAFETY: BSP-only, before AP startup. Hardware RAM facts were
        // published before e820 reservations; only assigned prefetchable VGA
        // apertures are eligible for optional WC.
        unsafe { fstart_arch::x86::mtrr::install_final_solution(&wc) }
    }
}

impl<B: IntelBoard> Ramstage<B, MemoryMap> {
    /// Enumerate and allocate PCI around the chipset's fixed BARs and I/O,
    /// then switch to the final page tables and cache policy.
    pub fn scan_bus(mut self) -> Ramstage<B, Enumerated> {
        self.phase(fstart_timestamp::id::BUS_SCAN, Self::scan_bus_inner);
        self.phase(
            fstart_timestamp::id::INSTALL_PAGE_TABLES,
            Self::install_page_tables,
        );
        self.into()
    }
}

impl<B: IntelBoard, E> Ramstage<B, Early<MemoryMap, E>> {
    /// Enumerate and allocate PCI after [`Ramstage::start_cpus_early`],
    /// switch every AP to the final CR3, and apply any WC apertures through
    /// the synchronized MTRR rendezvous.
    pub fn scan_bus(mut self) -> Ramstage<B, Early<Enumerated, E>> {
        self.phase(fstart_timestamp::id::BUS_SCAN, Self::scan_bus_inner);
        self.phase(fstart_timestamp::id::INSTALL_PAGE_TABLES, |rs| {
            let wc = rs.build_final_page_tables()?;
            #[cfg(target_arch = "x86_64")]
            {
                let mp = &rs.state.mp;
                let cr3: u64;
                // SAFETY: reading CR3 on BSP has no side effects.
                unsafe {
                    core::arch::asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack, preserves_flags));
                }
                mp.scope(|scope| {
                    // SAFETY: `cr3` maps all active code, stacks, and low memory.
                    scope.broadcast(&|| unsafe {
                        core::arch::asm!("mov cr3, {}", in(reg) cr3, options(nostack, preserves_flags));
                    });
                });
                // SAFETY: BSP-only after PCI allocation with interrupts off.
                unsafe { fstart_arch::x86::mtrr::install_write_combining(wc, mp)? };
                fstart_log::info!("mp: switched {} APs to final CR3", mp.num_aps());
            }
            #[cfg(not(target_arch = "x86_64"))]
            let _ = wc;
            Ok(())
        });
        let (early, next) = self.transition(());
        next.transition(early.advance()).1
    }
}

impl<B: IntelRamstageBoard, S> Ramstage<B, S> {
    fn init_chipset_inner(&mut self) -> Result<(), ServiceError> {
        // coreboot sets subsystem IDs while enabling resources, before
        // init; the registers are commonly write-once.
        for entry in B::CONFIG.pci_subsystem_ids() {
            let dev = fstart_pci::ecam::EcamDevice::new(0, entry.device, entry.function);
            if dev.is_present() && !self.southbridge.program_subsystem_id(dev, entry.id) {
                fstart_log::error!(
                    "pci: 00:{:02x}.{} has no subsystem ID register",
                    entry.device,
                    entry.function
                );
            }
        }
        // coreboot pci_dev_set_subsystem(): every enabled onboard function
        // gets a subsystem ID, defaulting to its own VID/DID.
        if self.southbridge.onboard_subsystem_fallback() {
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
                        self.southbridge.program_subsystem_id(dev, 0);
                    }
                }
            }
        }
        // A suspended OS keeps the cold DSDT. Never hide Serial IO at a
        // different address; phase failure takes the cold reset path on S3.
        let store = &mut self.store;
        let retained = match self.southbridge.acpi_bar_snapshot() {
            Ok(bars) => crate::acpi_bars::retain(store, &bars, self.resume)?,
            Err(e) if self.resume => return Err(e),
            Err(e) => {
                fstart_log::warn!("ACPI BAR snapshot failed: {:?}", e);
                false
            }
        };
        if !retained {
            fstart_log::warn!("ACPI BAR snapshot not retained; withholding S3");
            self.withhold_s3();
        }
        if B::Platform::IOAPIC_VIRTUAL_WIRE {
            fstart_arch::x86::lapic::Lapic::from_msr().setup_virtual_wire(false);
        }
        let pci = self.pci.as_ref().ok_or(ServiceError::NotInitialized)?;
        B::Platform::init_devices(&mut self.northbridge, &mut self.southbridge, pci)
    }
}

impl<B: IntelRamstageBoard> Ramstage<B, Enumerated> {
    /// Program the chipset's devices.
    pub fn init_chipset(mut self) -> Ramstage<B, Chipset> {
        self.phase(fstart_timestamp::id::INIT_DEVICES, Self::init_chipset_inner);
        self.into()
    }
}

impl<B: IntelRamstageBoard, E> Ramstage<B, Early<Enumerated, E>> {
    /// Program the chipset's devices while carrying the early-MP/SMM state.
    pub fn init_chipset(mut self) -> Ramstage<B, Early<Chipset, E>> {
        self.phase(fstart_timestamp::id::INIT_DEVICES, Self::init_chipset_inner);
        let (early, next) = self.transition(());
        next.transition(early.advance()).1
    }
}

impl<B: IntelRamstageBoard> Ramstage<B, Chipset> {
    /// Probe a discrete LPC/MMIO TIS TPM at [`fstart_driver_tpm::tis::BASE`],
    /// enforce S3 population retention in `TPM_STATE`, and run `Startup(Clear)`
    /// or `Startup(State)`.
    ///
    /// On S3 resume, a changed population or failed `Startup(State)` aborts
    /// resume via [`Self::fail`]. On cold boot, failures withhold S3 (and, for
    /// failed startup, omit the TPM device from ACPI) without aborting boot.
    pub fn init_tis_tpm(&mut self) -> crate::tpm::TisProbe {
        use fstart_driver_tpm::tis;

        let resume = self.resume;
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
        let same_tpm = crate::tpm::same_population(&mut self.store, resume, id, irq);
        if !same_tpm {
            if resume {
                self.fail("retained TPM identity");
            }
            fstart_log::warn!("TPM: could not retain identity; withholding S3");
            self.withhold_s3();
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
                        self.fail("TPM resume");
                    }
                    fstart_log::warn!("TPM: cold startup failed; withholding TPM device and S3");
                    family = None;
                    self.withhold_s3();
                }
            }
        }
        crate::tpm::TisProbe { family, irq }
    }
}

impl<B: IntelRamstageBoard> Ramstage<B, MemoryMap> {
    /// Bring up APs and relocate SMM before `FspSiliconInit`. Permanent SMIs
    /// remain quiesced until [`Ramstage::activate_cpus`] activates and locks
    /// them after chipset initialization.
    pub fn start_cpus_early(
        mut self,
    ) -> Ramstage<
        B,
        Early<
            MemoryMap,
            <<B::Platform as IntelEarlyPlatform>::Southbridge as fstart_arch::x86::cpu::intel::smm::SmiControl>::EnableState,
        >,
    >{
        let smm_image = match self.load_smm_image() {
            Ok(image) => image,
            Err(()) => self.fail("SMM image load"),
        };
        let Ok((mp, relocated)) = init_mp_relocated::<B::Platform>(
            &self.northbridge,
            &self.southbridge,
            B::CONFIG.max_cpus(),
            self.resume,
            smm_image.as_deref(),
        ) else {
            self.fail("MP init");
        };
        self.transition(Early::new(mp, relocated)).1
    }
}

impl<B: IntelRamstageBoard, S> Ramstage<B, S> {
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

impl<B: IntelRamstageBoard, S> Ramstage<B, S> {
    fn finish_cpus(
        mut self,
        mp: fstart_arch::x86::mp::MpHandle,
        relocated: Option<
            fstart_arch::x86::cpu::intel::smm::RelocatedSmm<
                <<B::Platform as IntelEarlyPlatform>::Southbridge as fstart_arch::x86::cpu::intel::smm::SmiControl>::EnableState,
            >,
        >,
    ) -> Ramstage<B, Cpus> {
        if let Some(handler) = relocated
            && let Err(e) = handler.activate(&self.southbridge, &mp)
        {
            fstart_log::error!("{} SMM activation failed: {}", B::Platform::NAME, e.name());
            self.fail("SMM activate");
        }
        if self.northbridge.post_mp_init().is_err() {
            self.fail("northbridge post-MP init");
        }
        if self.southbridge.post_mp_init().is_err() {
            self.fail("southbridge post-MP init");
        }
        self.into()
    }
}

impl<B: IntelRamstageBoard>
    Ramstage<
        B,
        Early<
            Chipset,
            <<B::Platform as IntelEarlyPlatform>::Southbridge as fstart_arch::x86::cpu::intel::smm::SmiControl>::EnableState,
        >,
    >
{
    /// Activate and lock permanent SMIs after [`Ramstage::start_cpus_early`]
    /// relocated SMM before `FspSiliconInit`.
    pub fn activate_cpus(self) -> Ramstage<B, Cpus> {
        let (early, next) = self.transition(());
        next.finish_cpus(early.mp, early.relocated)
    }
}

impl<B: IntelRamstageBoard> Ramstage<B, Chipset> {
    /// Bring up the APs with the CPU driver and, when the FFS carries an SMM
    /// image (`smm.bin`), relocate SMBASE, install the handler in TSEG and
    /// lock SMRAM.
    pub fn start_cpus(mut self) -> Ramstage<B, Cpus> {
        let smm_image = match self.load_smm_image() {
            Ok(image) => image,
            Err(()) => self.fail("SMM image load"),
        };
        let Ok((mp, relocated)) = init_mp_relocated::<B::Platform>(
            &self.northbridge,
            &self.southbridge,
            B::CONFIG.max_cpus(),
            self.resume,
            smm_image.as_deref(),
        ) else {
            self.fail("MP init");
        };
        self.finish_cpus(mp, relocated)
    }
}

impl<B: IntelRamstageBoard> Ramstage<B, Cpus> {
    /// Cache the boot media and set up what later phases read from it. The
    /// FFS itself has been mounted and verified since entry.
    pub fn verify_boot_media(mut self) -> Ramstage<B, Verified> {
        self.phase(fstart_timestamp::id::MOUNT_BOOT_MEDIA, |rs| {
            fstart_arch::x86::boot::enable_boot_media_rom_cache();
            if rs.resume {
                // Point the chipset back at what the cold boot published,
                // e.g. the graphics OpRegion kept in the store.
                let opregion = rs
                    .store
                    .find(fstart_store::tag::IGD_OPREGION)
                    .and_then(|entry| u32::try_from(rs.store.address(&entry)).ok());
                return rs.northbridge.resume_init(opregion);
            }
            rs.northbridge.stage_local_init()
        });
        self.into()
    }
}

impl<B: IntelRamstageBoard> Ramstage<B, Verified> {
    /// The graphics OpRegion and modeset read the VBT out of the verified
    /// boot media. On S3 resume the platform decides: chipsets whose OS
    /// driver restores the screen skip the modeset.
    pub fn init_display(mut self) -> Ramstage<B, Displayed> {
        self.phase(fstart_timestamp::id::DISPLAY_INIT, |rs| {
            if rs.resume && !B::Platform::RESUME_DISPLAY_INIT {
                fstart_log::info!("display init skipped on S3 resume");
                return Ok(());
            }
            // The OpRegion lives in the store, which survives S3 (coreboot
            // keeps it in CBMEM).
            let store = &mut rs.store;
            rs.northbridge.post_verify_init(&mut |size| {
                let entry = store.add(fstart_store::tag::IGD_OPREGION, size, 12).ok()?;
                // SAFETY: a fresh store entry of `size` bytes, identity
                // mapped and owned by the OS once published; never handed
                // out twice.
                Some(unsafe {
                    core::slice::from_raw_parts_mut(store.address(&entry) as *mut u8, size)
                })
            })
        });
        self.into()
    }
}

impl<B: IntelRamstageBoard> Ramstage<B, Displayed> {
    /// POST an optional discrete display through the shared VBIOS executor.
    /// The board supplies its vendor and existing ACPI companion scope. Assets
    /// are authenticated FFS files named `pciVVVV,DDDD.rom`. An absent GPU or
    /// missing ROM leaves a headless boot; a failed POST is never retried.
    #[cfg(target_arch = "x86_64")]
    pub fn init_pci_display(mut self, vendor: u16, scope: fstart_acpi::AcpiPath) -> Self {
        if self.resume {
            return self;
        }
        self.phase(fstart_timestamp::id::DISPLAY_INIT, |rs| {
            let pci = rs.pci.as_ref().ok_or(ServiceError::NotInitialized)?;
            let Some(address) = pci.devices().find(|&address| {
                pci.device(address)
                    .is_some_and(|d| d.vendor_id() == vendor && d.read8(0x0b) == 3)
            }) else {
                return Ok(());
            };
            let device = pci.device(address).ok_or(ServiceError::NotInitialized)?;
            let name = alloc::format!("pci{:04x},{:04x}.rom", vendor, device.device_id());
            let Some(rom) = fstart_core::services::ffs_context::read_verified_asset(&name) else {
                fstart_log::error!(
                    "display: missing authenticated {} (headless)",
                    name.as_str()
                );
                return Ok(());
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
            rs.pci_framebuffer = Some(display.framebuffer);
            let rom = fstart_acpi::video::rom_aml(&display.rom)
                .map_err(|_| ServiceError::HardwareError)?;
            rs.video_aml = fstart_acpi::aml_linker::scope_vec(scope.as_str(), &rom)
                .map_err(|_| ServiceError::HardwareError)?;
            Ok(())
        });
        self
    }

    /// Cold boots build tables; S3 resumes keep the ones the OS owns.
    pub fn boot_path(self) -> Path<B> {
        if self.resume {
            Path::Resume(self.into())
        } else {
            Path::Cold(self.into())
        }
    }
}

impl<B: IntelRamstageBoard> Ramstage<B, Cold> {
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
        mut self,
        identity: &crate::tables::SmbiosIdentity<'_>,
        board: &impl fstart_acpi::device::AcpiDevice<Config = ()>,
        extra_onboard: &[crate::tables::ExtraOnboardDevice<'_>],
    ) -> Ramstage<B, Ready> {
        self.mainboard = (identity.bb_manufacturer.into(), identity.bb_product.into());
        self.phase(fstart_timestamp::id::FINALIZE, |rs| {
            rs.northbridge.finalize_init()
        });
        self.phase(fstart_timestamp::id::EMIT_TABLES, |rs| {
            rs.emit_acpi(board)?;
            rs.emit_smbios(identity, extra_onboard)?;
            rs.reserve_coreboot_window()
        });
        // Nothing is added to the store after the tables; a resume reuses it.
        self.phase(fstart_timestamp::id::SEAL_STORE, Self::seal_store);
        // Table allocation changes the memory map; payload loads must respect it.
        self.phase(
            fstart_timestamp::id::LOAD_MEMORY_POLICY,
            Self::refresh_load_policy,
        );
        self.into()
    }

    fn emit_acpi(
        &mut self,
        board: &impl fstart_acpi::device::AcpiDevice<Config = ()>,
    ) -> Result<(), ServiceError> {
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
        self.acpi_s5 = Some(fstart_core::description::AcpiSleepControl::new(
            x86.pmbase + fstart_driver_intel::southbridge::pmio_ich::PM1_CNT,
            fstart_driver_intel::southbridge::pmio_ich::S5_SLEEP_TYPE,
        ));
        let platform = fstart_acpi::platform::PlatformConfig::X86(x86);
        let (northbridge, southbridge) = (&self.northbridge, &self.southbridge);
        // What the OS is told about the root bridges is what the allocator
        // was given.
        let roots = self.pci.as_ref().ok_or(ServiceError::NotInitialized)?;
        let roots = roots.roots();
        let tables = crate::acpi::collect(northbridge, southbridge, roots, board, &self.video_aml)
            .map_err(|_| ServiceError::HardwareError)?;
        let store = &mut self.store;
        self.ctx.acpi = Some(
            crate::tables::prepare_acpi(
                store,
                &platform,
                &tables.dsdt,
                tables.extra,
                fstart_acpi::flog::build_reserved(),
            )
            .map_err(|_| ServiceError::HardwareError)?,
        );
        Ok(())
    }

    fn emit_smbios(
        &mut self,
        identity: &crate::tables::SmbiosIdentity<'_>,
        extra_onboard: &[crate::tables::ExtraOnboardDevice<'_>],
    ) -> Result<(), ServiceError> {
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
            pci: self.pci.as_ref(),
            ports: &ports,
            extra_onboard,
            processor_counts: self.northbridge.processor_counts(),
        };
        let smbios =
            crate::tables::prepare_smbios(store, self.ctx.e820_state(), identity, &runtime)?;
        self.ctx.set_smbios(Some(smbios));
        Ok(())
    }

    /// Filled at payload launch; sized and reserved now, before sealing.
    fn reserve_coreboot_window(&mut self) -> Result<(), ServiceError> {
        #[cfg(feature = "payload-coreboot")]
        {
            let size =
                fstart_payload::coreboot::window_size().ok_or(ServiceError::NotInitialized)?;
            let store = &mut self.store;
            let entry = store
                .add(fstart_store::tag::COREBOOT, size, 12)
                .map_err(|_| ServiceError::InvalidParam)?;
            self.coreboot_window = Some((store.address(&entry) as u64, size));
        }
        Ok(())
    }

    fn seal_store(&mut self) -> Result<(), ServiceError> {
        let store = &mut self.store;
        crate::store::seal(store, self.ctx.e820_state_mut(), self.geometry)?;
        // ACPI tables, FACS included, must survive S3: keep them as NVS.
        if let Some(acpi) = store.find(fstart_store::tag::ACPI) {
            self.ctx.e820_state_mut().set_range_kind(
                store.address(&acpi) as u64,
                (acpi.len() as u64).next_multiple_of(0x1000),
                fstart_core::services::memory_detect::E820Kind::Nvs,
            )?;
        }
        Ok(())
    }
}

impl<B: IntelRamstageBoard> Ramstage<B, Resume> {
    /// Recover the OS wake vector from the surviving FACS. The suspended OS
    /// owns the live tables; rebuilding them would overwrite its memory.
    pub fn keep_tables(mut self) -> Ramstage<B, Ready> {
        let e820 = self.ctx.e820();
        let store = &self.store;
        let acpi = (store.find(fstart_store::tag::ACPI))
            .map(|entry| (store.address(&entry) as u64, entry.len() as u64));
        self.wake_vector = acpi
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
        self.phase(
            fstart_timestamp::id::LOAD_MEMORY_POLICY,
            Self::refresh_load_policy,
        );
        self.into()
    }
}

impl<B: IntelRamstageBoard> Ramstage<B, Ready> {
    /// Lock down the chipset, quiesce the CPUs and leave: to the OS wake
    /// vector on S3 resume, to the payload otherwise.
    pub fn boot(mut self) -> ! {
        self.phase(fstart_timestamp::id::FINALIZE, |rs| {
            if rs.resume {
                rs.northbridge.finalize_init()?;
            }
            rs.southbridge.finalize_init()
        });
        // mp_init leaves APs polling firmware mailboxes. Stop that activity before
        // either payload or S3-resume ownership is transferred to the OS.
        if !fstart_arch::x86::mp::park_aps_for_payload() {
            fstart_log::error!(
                "{}: failed to quiesce APs for OS handoff; resetting",
                B::Platform::NAME
            );
            fstart_log::flush();
            self.reset_system();
        }
        if self.resume {
            match self.wake_vector {
                Some(vector) => {
                    fstart_log::info!("resuming OS at wake vector {:#x}", vector);
                    fstart_log::flush();
                    fstart_arch::x86::boot::s3_wake::jump_to_wakeup_vector(vector);
                }
                None => {
                    // No valid vector means the surviving tables are unusable;
                    // come up cleanly instead of booting over the suspended OS.
                    fstart_log::error!("S3 resume without a wake vector, resetting");
                    fstart_log::flush();
                    self.reset_system();
                }
            }
        }
        if let Err(error) = B::Platform::leave_firmware(&mut self.northbridge) {
            fstart_log::error!("{} ramstage: {:?}", B::Platform::NAME, error);
            self.fail("the last silicon init");
        }
        fstart_timestamp::add(fstart_timestamp::id::LOAD_PAYLOAD);
        self.hand_off()
    }

    /// Describe the machine to the build's payload launcher and boot it.
    fn hand_off(&self) -> ! {
        use fstart_payload::{Description, Handoff, Placement, Range};
        let (firmware_base, firmware_size) = self.ctx.firmware_region();
        // ACPI, SMBIOS and the coreboot window all live in the store.
        let tables = [Range::new(
            self.store.base() as u64,
            self.store.used() as u64,
        )];
        let mut description =
            Description::new(self.e820(), Range::new(firmware_base, firmware_size as u64));
        description.console = self.console;
        description.uart = self.uart;
        // The payload is told about the root bridge the allocator has.
        description.pci_root = self
            .pci
            .as_ref()
            .and_then(|pci| pci.roots().first())
            .map(|root| root.info());
        description.framebuffer = self
            .pci_framebuffer
            .or_else(|| self.northbridge.framebuffer_info());
        description.acpi = self.ctx.acpi;
        description.acpi_s5 = self.acpi_s5.as_slice();
        description.smbios = self.ctx.smbios();
        description.mainboard = (&self.mainboard.0, &self.mainboard.1);
        description.tables = &tables;
        let placement = Placement {
            // SAFETY: the northbridge opened the PAM shadow at early init and
            // nothing of the firmware lives in it; the window is a sealed,
            // reserved store entry.
            #[cfg(feature = "payload-coreboot")]
            coreboot_window: self
                .coreboot_window
                .map(|(base, size)| unsafe { fstart_payload::coreboot::Window::new(base, size) }),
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
                    if let Some(deferred) = self.deferred_buffer {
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
fn open_variable_storage<B: IntelRamstageBoard>(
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

fn init_mp_relocated<P: IntelRamstagePlatform>(
    northbridge: &P::Northbridge,
    southbridge: &P::Southbridge,
    max_cpus: u16,
    resume: bool,
    smm_image: Option<&[u8]>,
) -> Result<
    (
        fstart_arch::x86::mp::MpHandle,
        Option<
            fstart_arch::x86::cpu::intel::smm::RelocatedSmm<
                <P::Southbridge as fstart_arch::x86::cpu::intel::smm::SmiControl>::EnableState,
            >,
        >,
    ),
    ServiceError,
> {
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
    Ok((mp, relocated))
}

pub struct MainstageCtx {
    e820: fstart_core::services::memory_detect::E820State,
    acpi: Option<fstart_core::description::AcpiTables>,
    smbios: Option<u64>,
    firmware_base: u64,
    firmware_size: usize,
}

impl MainstageCtx {
    pub(crate) fn new(firmware_base: u64, firmware_size: usize) -> Self {
        Self {
            e820: fstart_core::services::memory_detect::E820State::new(),
            acpi: None,
            smbios: None,
            firmware_base,
            firmware_size,
        }
    }

    #[must_use]
    pub fn e820(&self) -> &[E820Entry] {
        self.e820.entries()
    }

    #[must_use]
    pub fn total_ram(&self) -> u64 {
        self.e820.total_ram()
    }

    #[must_use]
    pub fn e820_state(&self) -> &fstart_core::services::memory_detect::E820State {
        &self.e820
    }

    pub(crate) fn e820_state_mut(
        &mut self,
    ) -> &mut fstart_core::services::memory_detect::E820State {
        &mut self.e820
    }

    #[must_use]
    pub const fn acpi_rsdp(&self) -> Option<u64> {
        match self.acpi {
            Some(acpi) => Some(acpi.rsdp),
            None => None,
        }
    }

    #[must_use]
    pub const fn smbios(&self) -> Option<u64> {
        self.smbios
    }

    #[must_use]
    pub const fn firmware_region(&self) -> (u64, usize) {
        (self.firmware_base, self.firmware_size)
    }

    pub(crate) fn set_smbios(&mut self, smbios: Option<u64>) {
        self.smbios = smbios;
    }
}
