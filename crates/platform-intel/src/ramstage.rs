extern crate alloc;

use crate::boot::{install_intel_load_policy, mount_intel_ffs};
use crate::{
    Chipset as _, ChipsetOf, IntelBoard, IntelNorthbridgeDriver, IntelPlatform,
    IntelPlatformConfig, IntelSouthbridgeDriver, RamstageChipset, chipset::Graphics, layout,
};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use fstart_arch::x86::mp::MpHandle;
use fstart_core::services::memory_detect::E820State;
use fstart_core::services::{ConsoleDevice, ServiceError};
use fstart_log::StaticConsole;

type Nb<B> = <ChipsetOf<B> as crate::Chipset>::Northbridge;
type Sb<B> = <ChipsetOf<B> as crate::Chipset>::Southbridge;
type StartedCpus<B> = <ChipsetOf<B> as RamstageChipset>::Cpus;

pub struct Entered;
pub struct Console(Output);
pub struct MemoryMap(Mapped);
/// Every processor waits for work.
pub struct Started<B: IntelBoard>(Mapped, StartedCpus<B>);
pub struct Enumerated<B: IntelBoard>(Hardware, StartedCpus<B>);
pub struct Chipset<B: IntelBoard>(Hardware, StartedCpus<B>);
/// All CPUs are set up and SMM is installed.
pub struct Cpus(Hardware, MpHandle);
pub struct Displayed(Shown, MpHandle);
pub struct Cold(Shown, MpHandle);
pub struct Resume(MpHandle);
/// The chipset is locked and the other processors are parked.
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

struct Shown {
    hardware: Hardware,
    display: Option<Display>,
}

/// The display the payload draws on.
enum Display {
    /// The chipset's own, in the mode the chipset set.
    Integrated(fstart_core::services::FramebufferInfo),
    #[cfg_attr(
        not(target_arch = "x86_64"),
        expect(dead_code, reason = "only 64-bit stages run an option ROM")
    )]
    Pci(PciDisplay),
}

/// A PCI display its authenticated option ROM initialized.
struct PciDisplay {
    framebuffer: fstart_core::services::FramebufferInfo,
    /// The ROM for the OS driver, in the display's ACPI scope.
    aml: Vec<u8>,
}

/// How the boot ends.
enum Os {
    Payload(Box<Payload>),
    /// At the wake vector of the suspended OS, if its tables still have one.
    Wake(Option<u32>),
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
type SlotAuthority =
    fstart_payload::slots::Authority<fstart_driver_intel::southbridge::spi::SlotWriter>;

#[cfg(feature = "payload-uefi-basic")]
type VariableStorage = fstart_payload::crabefi::settings::FlashStorage<
    fstart_driver_intel::southbridge::spi::CacheSpi,
>;

/// The tables and the flash services they describe travel together to launch.
struct Payload {
    shown: Shown,
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    slots: SlotAuthority,
    #[cfg(feature = "payload-uefi-basic")]
    storage: Option<VariableStorage>,
    acpi: fstart_core::description::AcpiTables,
    acpi_s5: fstart_core::description::AcpiSleepControl,
    smbios: u64,
    mainboard: (String, String),
    #[cfg(feature = "payload-coreboot")]
    coreboot_window: (u64, usize),
}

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
    chipset: ChipsetOf<B>,
    e820: E820State,
    region: fstart_stage::slot::BootRegion,
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    updates: Option<(
        fstart_driver_intel::southbridge::spi::SlotReservation,
        fstart_ffs::root::SlotContract,
    )>,
    geometry: layout::IntelBootLayout<'static>,
    store: fstart_store::Store,
    resume: bool,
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
        self.chipset.reset()
    }

    /// Something an S3 resume needs was not retained: the OS must not be
    /// offered S3 on this boot.
    fn withhold_s3(&mut self) {
        self.chipset.set_s3(false);
    }

    fn refresh_load_policy(&mut self) -> Result<(), ServiceError> {
        install_intel_load_policy(self.e820.entries(), self.geometry)
    }

    /// The chipset's last locks can still change SPI write access. Open
    /// payload services and advertise updates only after they are in force.
    fn finalize(&mut self, mp: MpHandle) {
        self.step(fstart_timestamp::id::FINALIZE, |machine| {
            machine.chipset.lock_memory()?;
            // SAFETY: both paths here have initialized the devices and CPUs.
            unsafe { machine.chipset.finish(mp) }
        });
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

    #[must_use]
    pub const fn is_resume(&self) -> bool {
        self.machine.resume
    }

    #[must_use]
    pub fn northbridge(&self) -> &Nb<B> {
        self.machine.chipset.chips().0
    }

    #[must_use]
    pub fn southbridge(&self) -> &Sb<B> {
        self.machine.chipset.chips().1
    }

    pub fn southbridge_mut(&mut self) -> &mut Sb<B> {
        self.machine.chipset.chips_mut().1
    }

    /// The southbridge's SMBus, for board devices on it (clock generator,
    /// EEPROM). Transfers fail while the chipset has not brought it up.
    pub fn smbus(&mut self) -> impl fstart_core::services::SmBus + '_ {
        self.machine.chipset.chips_mut().1.smbus_mut()
    }
}

impl<B: IntelBoard> Ramstage<B, Entered> {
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
        // S3 resume is bootblock policy transported through the postcar stash.
        let stash =
            crate::boot::handoff(geometry).unwrap_or_else(|_| crate::reset_failed_resume::<B>());
        let resume =
            stash.boot_flags & fstart_arch::x86::boot::car_teardown::BOOT_FLAG_S3_RESUME != 0;
        let abort = || -> ! {
            if resume {
                crate::reset_failed_resume::<B>();
            }
            fstart_arch::x86::boot::halt()
        };
        let store = crate::store::open(geometry).unwrap_or_else(|_| abort());
        crate::store::attach_timestamps(&store);
        crate::store::attach_console(&store);
        fstart_timestamp::add_at(fstart_timestamp::id::RAMSTAGE_START, entry);
        // Postcar authenticated our initialized image before entry. Mount the FFS
        // by the bounded directory reference, its verified bytes kept in RAM.
        // Drivers use the published verified asset service, not a new signature.
        fstart_timestamp::add(fstart_timestamp::id::IMPORT_BOOT_CONTEXT);
        let image = fstart_core::description::Range::new(stash.image_base, stash.image_size);
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        let config = crate::boot::prolog().unwrap_or_else(|_| abort());
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        let region = crate::store::region(&store, &config)
            .ok()
            .filter(|region| region.ffs == image)
            .unwrap_or_else(|| abort());
        #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
        let region = fstart_stage::slot::BootRegion::plain(image);
        let mounted = mount_intel_ffs(stash);
        fstart_timestamp::add(fstart_timestamp::id::PRE_BUS_SCAN);
        let chipset = RamstageChipset::open(B::CONFIG, resume).unwrap_or_else(|e| {
            fstart_log::error!("{} ramstage: chipset: {:?}", B::Platform::NAME, e);
            if resume {
                crate::reset_failed_resume::<B>();
            }
            halt(e)
        });
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        let updates = crate::boot::Updates::from_prolog::<B>(geometry, &config)
            .unwrap_or_else(|_| abort())
            .map(|update| {
                let bios = update.bios(geometry).unwrap_or_else(|_| abort());
                // SAFETY: chipset open bound ECAM. The BSP still owns SPI and
                // no writer is open. The linked slots exclude the mutable prefix.
                let slots = unsafe {
                    Sb::<B>::SPI.verify_ro(bios, update.capacity..update.chip_size, update.slots)
                }
                .unwrap_or_else(|_| abort());
                (slots, update.contract)
            });
        let machine = Box::new(Machine::<B> {
            chipset,
            e820: E820State::new(),
            region,
            #[cfg(all(target_arch = "x86_64", target_os = "none"))]
            updates,
            geometry,
            store,
            resume,
            options: fstart_options::Report::new(),
        });
        // Reported only now: a failed resume resets through the chipset.
        if let Err(error) = mounted {
            fstart_log::error!("{} ramstage: FFS: {:?}", B::Platform::NAME, error);
            machine.fail("FFS mount");
        }
        Self {
            machine,
            phase: Entered,
        }
    }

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
        let Machine {
            chipset, options, ..
        } = &mut *machine;
        let (northbridge, southbridge) = chipset.chips_mut();
        crate::options::chipset_into(northbridge, southbridge, options);
        let early = RamstageChipset::early_init(chipset);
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
    pub fn memory_map(self) -> Ramstage<B, MemoryMap> {
        let Self {
            mut machine,
            phase: Console(console),
        } = self;
        let detected = (|| {
            let Machine {
                chipset,
                e820,
                store,
                ..
            } = &mut *machine;
            // SAFETY: a chipset that resumes follows no address in the store.
            // Otherwise `enter` opened the one that the bootblock of this boot
            // filled, and only this crate adds to it. The stages in between
            // load into their own windows, so what it points at is untouched.
            unsafe { chipset.detect_memory(e820, store)? };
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
        let persisted =
            crate::memory_cache::commit_pending::<B>(&self.chipset, self.region.ffs, store);
        use fstart_resume::stage_cache::CachedStage;
        let enabled = <ChipsetOf<B> as crate::Chipset>::S3_RESUME
            && persisted.is_ok()
            && fstart_resume::cached(store, &[CachedStage::Postcar, CachedStage::Mainstage]);
        if let Err(error) = persisted {
            fstart_log::error!(
                "memory cache: commit failed code {}; S3 withheld",
                error as u8
            );
        }
        self.chipset.set_s3(enabled);
    }
}

impl<B: IntelBoard> Ramstage<B, MemoryMap> {
    /// Start the other processors. They wait for work from here on;
    /// [`Ramstage::finish_cpus`] sets them up.
    pub fn start_cpus(self) -> Ramstage<B, Started<B>> {
        let Self {
            mut machine,
            phase: MemoryMap(mapped),
        } = self;
        let Ok(smm_image) = machine.load_smm_image() else {
            machine.fail("SMM image load")
        };
        let cpus = machine.step(fstart_timestamp::id::START_CPUS, |machine| {
            // SAFETY: the one call, on the BSP; no other processor has started.
            unsafe { machine.chipset.start_cpus(smm_image) }
        });
        Ramstage {
            machine,
            phase: Started(mapped, cpus),
        }
    }
}

impl<B: IntelBoard> Ramstage<B, Started<B>> {
    /// Enumerate and allocate PCI around the chipset's fixed BARs and I/O,
    /// then switch every processor to the final page tables and cache policy.
    pub fn scan_bus(self) -> Ramstage<B, Enumerated<B>> {
        let Self {
            mut machine,
            phase: Started(mapped, cpus),
        } = self;
        let pci = machine.step(fstart_timestamp::id::BUS_SCAN, |machine| {
            machine.chipset.scan_pci()
        });
        machine.step(fstart_timestamp::id::INSTALL_PAGE_TABLES, |machine| {
            machine.install_page_tables(&pci, cpus.as_ref())
        });
        Ramstage {
            machine,
            phase: Enumerated(Hardware { mapped, pci }, cpus),
        }
    }
}

impl<B: IntelBoard> Machine<B> {
    fn install_page_tables(
        &self,
        pci: &fstart_pci::PciEcam,
        mp: &MpHandle,
    ) -> Result<(), ServiceError> {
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
        // and add detected high RAM and assigned BARs. Every processor runs in
        // the low map.
        #[cfg(target_arch = "x86_64")]
        {
            let tables =
                unsafe { fstart_arch::x86::boot::paging::IdentityTables::build(ram.chain(bars))? };
            let base = unsafe { tables.install_on(mp) };
            fstart_log::info!("paging: final DRAM identity tables at {:#x}", base);
        }
        // Protected-mode stages run unpaged.
        #[cfg(not(target_arch = "x86_64"))]
        let _ = (ram, bars);
        let wc = pci
            .prefetchable_vga_windows()
            .map(|window| (window.base, window.size))
            .collect::<Vec<_>>();
        // Always, as FSP-S may have changed the BSP's MTRRs.
        // SAFETY: the BSP, with interrupts off everywhere, after allocation.
        // Hardware RAM facts were published before e820 reservations; only
        // assigned prefetchable VGA apertures are eligible for optional WC.
        unsafe { fstart_arch::x86::mtrr::install_final_solution_on(mp, &wc) }
    }
}

impl<B: IntelBoard> Ramstage<B, Enumerated<B>> {
    pub fn init_chipset(self) -> Ramstage<B, Chipset<B>> {
        let Self {
            mut machine,
            phase: Enumerated(hardware, cpus),
        } = self;
        machine.step(fstart_timestamp::id::INIT_DEVICES, |machine| {
            machine
                .chipset
                .init_devices(&hardware.pci, &mut machine.store)
        });
        Ramstage {
            machine,
            phase: Chipset(hardware, cpus),
        }
    }
}

impl<B: IntelBoard> Ramstage<B, Chipset<B>> {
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

    /// Something the board needs for an S3 resume is missing: the OS must not
    /// be offered S3 on this boot.
    pub fn withhold_s3(&mut self) {
        self.machine.withhold_s3();
    }

    /// Set up the model of every processor and, when the FFS carries an SMM
    /// image (`smm.bin`), relocate SMBASE, install the handler in TSEG and
    /// lock SMRAM.
    pub fn finish_cpus(self) -> Ramstage<B, Cpus> {
        let Self {
            mut machine,
            phase: Chipset(hardware, cpus),
        } = self;
        let mp = machine.chipset.finish_cpus(cpus).unwrap_or_else(|error| {
            fstart_log::error!("CPU setup: {:?}", error);
            machine.fail("CPU setup")
        });
        Ramstage {
            machine,
            phase: Cpus(hardware, mp),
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
    /// Set up the graphics device. The OpRegion and the modeset read the VBT out
    /// of the verified boot media. An S3 resume leaves the screen to the OS.
    pub fn init_display(self) -> Ramstage<B, Displayed> {
        let Self {
            mut machine,
            phase: Cpus(hardware, mp),
        } = self;
        let framebuffer = machine.step(fstart_timestamp::id::DISPLAY_INIT, |machine| {
            // Later assets come from the flash too.
            fstart_arch::x86::boot::enable_boot_media_rom_cache();
            // The OpRegion lives in the store, which survives S3 (coreboot
            // keeps it in CBMEM).
            let store = &mut machine.store;
            if machine.resume {
                let opregion = (store.find(fstart_store::tag::IGD_OPREGION))
                    .and_then(|entry| u32::try_from(store.address(&entry)).ok());
                return machine.chipset.init_graphics(Graphics::Resume(opregion));
            }
            machine.chipset.init_graphics(Graphics::Cold(&mut |size| {
                let entry = store.add(fstart_store::tag::IGD_OPREGION, size, 12).ok()?;
                // SAFETY: a fresh store entry of `size` bytes, identity
                // mapped and owned by the OS once published; never handed
                // out twice.
                Some(unsafe {
                    core::slice::from_raw_parts_mut(store.address(&entry) as *mut u8, size)
                })
            }))
        });
        Ramstage {
            machine,
            phase: Displayed(
                Shown {
                    hardware,
                    display: framebuffer.map(Display::Integrated),
                },
                mp,
            ),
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
        let pci = &self.phase.0.hardware.pci;
        let display = self.machine.step(fstart_timestamp::id::DISPLAY_INIT, |_| {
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
        if let Some(display) = display {
            self.phase.0.display = Some(Display::Pci(display));
        }
        self
    }

    pub fn boot_path(self) -> Path<B> {
        let Self {
            machine,
            phase: Displayed(shown, mp),
        } = self;
        if machine.resume {
            Path::Resume(Ramstage {
                machine,
                phase: Resume(mp),
            })
        } else {
            Path::Cold(Ramstage {
                machine,
                phase: Cold(shown, mp),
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
            phase: Cold(shown, mp),
        } = self;
        machine.finalize(mp);
        let payload = machine.step(fstart_timestamp::id::EMIT_TABLES, |machine| {
            let pci = &shown.hardware.pci;
            let video = match &shown.display {
                Some(Display::Pci(display)) => display.aml.as_slice(),
                Some(Display::Integrated(_)) | None => &[],
            };
            // Open the disjoint SPI reservations in order, while the BSP owns
            // the controller. Neither service runs until payload handoff.
            #[cfg(feature = "payload-uefi-basic")]
            let storage = B::FACTS
                .varstore_offset()
                .and_then(open_variable_storage::<B>);
            #[cfg(all(target_arch = "x86_64", target_os = "none"))]
            let slots = machine.open_slots();
            let (acpi, acpi_s5) = machine.emit_acpi(
                pci,
                board,
                video,
                #[cfg(all(target_arch = "x86_64", target_os = "none"))]
                &slots,
            )?;
            Ok(Box::new(Payload {
                #[cfg(feature = "payload-uefi-basic")]
                storage,
                #[cfg(all(target_arch = "x86_64", target_os = "none"))]
                slots,
                acpi,
                acpi_s5,
                smbios: machine.emit_smbios(pci, identity, extra_onboard)?,
                mainboard: (identity.bb_manufacturer.into(), identity.bb_product.into()),
                #[cfg(feature = "payload-coreboot")]
                coreboot_window: machine.reserve_coreboot_window()?,
                shown,
            }))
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
            phase: Ready(Os::Payload(payload)),
        }
    }
}

impl<B: IntelBoard> Machine<B> {
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    fn open_slots(&mut self) -> SlotAuthority {
        use fstart_driver_intel::southbridge::spi::SlotWriter;
        use fstart_payload::slots::{Geometry, Writer};
        let Some((reservation, contract)) = self.updates.take() else {
            return SlotAuthority::unavailable(ServiceError::NoDevice);
        };
        // SAFETY: the BSP runs in DRAM, with SPI idle. A mark-only writer
        // goes only to the confirmation service below.
        let flash = match unsafe { reservation.open() } {
            Ok(flash) => flash,
            Err(error) => return SlotAuthority::unavailable(error),
        };
        let writer = Writer {
            flash,
            lock: SlotWriter::lock,
        };
        let Some(ro) = writer.flash.protected_ro() else {
            return SlotAuthority::confirm_only(writer, ServiceError::NotSupported);
        };
        let geometry = Geometry {
            chip_size: ro.end,
            origin: 0,
            capacity: ro.start,
            contract,
        };
        // SAFETY: the open writer carries the verified RO range. Intel's
        // slot layout and the SPI reservation both count from chip byte zero.
        unsafe { SlotAuthority::protected(writer, geometry) }
    }

    fn emit_acpi(
        &mut self,
        pci: &fstart_pci::PciEcam,
        board: &impl fstart_acpi::device::AcpiDevice<Config = ()>,
        video: &[u8],
        #[cfg(all(target_arch = "x86_64", target_os = "none"))] slots: &SlotAuthority,
    ) -> Result<
        (
            fstart_core::description::AcpiTables,
            fstart_core::description::AcpiSleepControl,
        ),
        ServiceError,
    > {
        use fstart_acpi::platform::X86PlatformProvider;
        let (northbridge, southbridge) = self.chipset.chips();
        let mut x86 =
            southbridge.x86_platform_config(u32::from(fstart_arch::x86::mp::online_cpus()));
        // CPU ordinals are not LAPIC IDs. MP recorded each responding CPU's
        // hardware ID, including holes in Arrandale's APIC numbering.
        x86.apic_ids = fstart_arch::x86::mp::online_apic_ids().collect();
        // Cores before their second threads, so that an OS numbers them that
        // way; the APs checked in at random.
        x86.apic_ids
            .sort_unstable_by_key(|id| (fstart_arch::x86::mp::thread_of(*id), *id));
        x86.ioapics.extend(northbridge.io_apics());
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
        // What the OS is told about the root bridges is what the allocator
        // was given.
        let tables = crate::acpi::collect(northbridge, southbridge, pci.roots(), board, video)
            .map_err(|_| ServiceError::HardwareError)?;
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        let tables = {
            let mut tables = tables;
            if let Some(table) = slots.update_table(&self.region) {
                tables.extra.push(table.encode().to_vec());
            }
            tables
        };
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
        let (northbridge, southbridge) = self.chipset.chips();
        let inventory = northbridge.memory_inventory();
        let memory = (inventory.as_ref().map(|inventory| inventory.array()))
            .or_else(|| handed_on.as_ref().map(Into::into));
        // The board attaches its devices to physical root ports.
        let mut ports = [None; 8];
        for (port, attached) in (0u8..).zip(B::CONFIG.pcie_attached()) {
            if let Some(function) = southbridge.root_port_function(port) {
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
            processor_counts: northbridge.processor_counts(),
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
        let Self {
            mut machine,
            phase: Resume(mp),
        } = self;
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
        machine.finalize(mp);
        Ramstage {
            machine,
            phase: Ready(Os::Wake(vector)),
        }
    }
}

impl<B: IntelBoard> Ramstage<B, Ready> {
    pub fn boot(self) -> ! {
        let Self {
            machine,
            phase: Ready(os),
        } = self;
        let payload = match os {
            Os::Payload(payload) => payload,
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
        fstart_timestamp::add(fstart_timestamp::id::LOAD_PAYLOAD);
        machine.hand_off(*payload)
    }
}

impl<B: IntelBoard> Machine<B> {
    fn hand_off(&self, payload: Payload) -> ! {
        use fstart_payload::{Description, Handoff, Placement, Range};
        let shown = &payload.shown;
        let Hardware { mapped, pci } = &shown.hardware;
        // ACPI, SMBIOS and the coreboot window all live in the store.
        let store = [Range::new(
            self.store.base() as u64,
            self.store.used() as u64,
        )];
        let mut description = Description::new(self.e820.entries(), self.region.ffs);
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
        description.framebuffer = shown.display.as_ref().map(|display| match display {
            Display::Integrated(framebuffer) => *framebuffer,
            Display::Pci(display) => display.framebuffer,
        });
        description.acpi = Some(payload.acpi);
        description.acpi_s5 = core::slice::from_ref(&payload.acpi_s5);
        description.smbios = Some(payload.smbios);
        description.mainboard = (&payload.mainboard.0, &payload.mainboard.1);
        description.tables = &store;
        let placement = Placement {
            // SAFETY: the northbridge opened the PAM shadow at early init and
            // nothing of the firmware lives in it; the window is a sealed,
            // reserved store entry.
            #[cfg(feature = "payload-coreboot")]
            coreboot_window: Some(unsafe {
                let (base, size) = payload.coreboot_window;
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
            let deferred = mapped.deferred_buffer.map(|d| Range::new(d.base, d.size));
            handoff.attach_uefi_options(
                payload.storage,
                deferred,
                Some((&self.options, Some(crate::options::store()))),
            );
            if handoff.uefi.deferred_buffer.is_some() && B::Platform::RETAINING_WARM_RESET {
                use fstart_payload::crabefi::{RuntimeResetConfig, reset_mechanism};
                handoff.uefi.runtime_reset = Some(RuntimeResetConfig {
                    mechanism: reset_mechanism::X86_CF9_INIT,
                    reserved: 0,
                    io_or_mmio_base: 0xcf9,
                });
            }
        }
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        payload
            .slots
            .boot(handoff, &self.region, fstart_driver_rtc::Cmos);
        #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
        fstart_payload::boot(handoff)
    }
}

#[cfg(feature = "payload-uefi-basic")]
fn open_variable_storage<B: IntelBoard>(relative_offset: u32) -> Option<VariableStorage> {
    use fstart_driver_intel::southbridge::spi::{CacheSpi, FlashExtent};
    let size = crate::facts::VARSTORE_SIZE;
    if !crate::boot::reserved_flash("varstore", relative_offset, size) {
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
    // the flash reservation above.
    let flash = match unsafe { crate::mutable_flash::<B>(extent) } {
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
