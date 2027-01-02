use crate::{
    BootPath, BootblockChipset, Chipset, ChipsetOf, IntelBoard, IntelPlatform,
    IntelSouthbridgeDriver, IntelStages, chipset::BootstrapWindows,
};
use fstart_core::layout::RegionKind;
use fstart_core::services::{ConsoleDevice, ServiceError};
use fstart_driver_intel::restart::{Restart, Stop};
use fstart_log::StaticConsole;
use fstart_stage::slot::BootRegion;

/// Boot timestamps until the firmware store exists, in CAR.
#[repr(C, align(8))]
struct CarTimestamps([u8; fstart_timestamp::table_size(32)]);
static mut CAR_TIMESTAMPS: CarTimestamps = CarTimestamps([0; fstart_timestamp::table_size(32)]);

/// Capacity of the store's timestamp table for the whole boot.
const TIMESTAMP_CAPACITY: usize = 96;

type Nb<B> = <ChipsetOf<B> as Chipset>::Northbridge;
type Sb<B> = <ChipsetOf<B> as Chipset>::Southbridge;

pub struct Early;
pub struct Console;
pub struct Trained(Training);
pub struct Dram(Training);

/// The board's memory cache after training; `None` on a board without one.
/// The captured record itself stays in CAR, out of the moving phase state.
type Training = Option<CachedTraining>;

struct CachedTraining {
    key: [u8; 32],
    /// This boot's training, unless the cached one was replayed as it is.
    captured: Option<&'static [u8]>,
}

/// The bootblock of an Intel CAR board, in phase `S`, which holds what the
/// phases so far created.
pub struct Bootblock<B: IntelBoard, S = Early> {
    machine: Machine<B>,
    phase: S,
}

/// What every phase works on.
struct Machine<B: IntelBoard> {
    chipset: ChipsetOf<B>,
    geometry: crate::layout::IntelBootLayout<'static>,
    region: BootRegion,
    boot_path: BootPath,
}

impl<B: IntelBoard, S> Bootblock<B, S> {
    pub fn northbridge(&self) -> &Nb<B> {
        self.machine.chipset.chips().0
    }

    /// The northbridge, for board input to memory init (memory-down SPD).
    pub fn northbridge_mut(&mut self) -> &mut Nb<B> {
        self.machine.chipset.chips_mut().0
    }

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

    /// Cold, warm or S3 resume. `Normal` until [`Bootblock::console`].
    pub fn boot_path(&self) -> BootPath {
        self.machine.boot_path
    }

    /// Stop the boot: an S3 resume resets instead of booting over retained
    /// state, anything else halts.
    pub fn fail(&self, what: &str) -> ! {
        self.machine.fail(what)
    }
}

impl<B: IntelBoard> Machine<B> {
    fn fail(&self, what: &str) -> ! {
        fail::<B>(&self.chipset, self.boot_path, what)
    }

    /// Go on, stop the boot, or do the reset the chipset's setup needs.
    fn check<T>(&self, what: &str, result: Result<T, impl Into<Stop>>) -> T {
        match result.map_err(Into::into) {
            Ok(value) => value,
            Err(Stop::Failed(_)) => self.fail(what),
            Err(Stop::Restart(restart)) => self.restart(restart),
        }
    }

    fn restart(&self, restart: Restart) -> ! {
        crate::restart::execute(&self.region, self.boot_path == BootPath::S3Resume, restart)
    }

    /// Cache the BIOS window write-protect for the rest of the bootblock, on
    /// platforms whose cache-as-RAM entry leaves the ROM uncached.
    fn cache_bios_window(&self) {
        let (base, size) = self.check("BIOS cache window", self.geometry.firmware());
        // SAFETY: the BSP owns CAR and no AP is running. The window is the
        // linked BIOS region, which the chipset's early init decoded.
        match unsafe { fstart_arch::x86::mtrr::cache_car_bios_window(base, size as u64) } {
            Ok(()) => {
                fstart_log::debug!("XIP: BIOS window {:#x} (+{:#x}) cached WP", base, size);
            }
            Err(_) => {
                fstart_log::warn!("XIP: BIOS WP cache unavailable; continuing without it");
            }
        }
    }
}

/// [`Machine::fail`], once per board rather than once per phase.
#[inline(never)]
fn fail<B: IntelBoard>(chipset: &ChipsetOf<B>, path: BootPath, what: &str) -> ! {
    fstart_log::error!("{} bootblock: {} failed", B::Platform::NAME, what);
    if path == BootPath::S3Resume {
        fstart_log::error!(
            "{}: invalid retained boot state; resetting cleanly",
            B::Platform::NAME
        );
        // A failure in RO precedes the normal boot_path acknowledgement.
        // Clear only the pending S3 indication before issuing the reset.
        use fstart_driver_intel::southbridge::pmio_ich::PmIo;
        PmIo::new(chipset.chips().1.io_blocks()[0].base).take_s3_wake();
        chipset.reset();
    }
    fstart_arch::x86::boot::halt()
}

impl<B: IntelBoard> Bootblock<B, Early> {
    pub fn enter() -> Self {
        fstart_stage::anchor::initial_stage();
        let entry = fstart_timestamp::now();
        // SAFETY: CAR-resident bootblock data, used only through the table.
        unsafe {
            let car = &raw mut CAR_TIMESTAMPS;
            fstart_timestamp::init(
                car.cast(),
                size_of::<CarTimestamps>(),
                fstart_arch::x86::boot::reset_tsc(),
            );
        }
        fstart_timestamp::add_at(fstart_timestamp::id::BOOTBLOCK_START, entry);
        #[cfg(feature = "bundle")]
        if let Some(car_log) = B::Platform::bootblock_car_log() {
            // SAFETY: platform-owned CAR BSS slice, exclusive for bootblock lifetime.
            unsafe { fstart_log::mem::init(car_log.as_mut_ptr(), car_log.len()) };
        }
        let (Ok(chipset), Ok(geometry)) = (
            BootblockChipset::open(B::CONFIG),
            crate::layout::IntelBootLayout::current(0),
        ) else {
            fstart_arch::x86::boot::halt()
        };
        let (base, size) = geometry
            .firmware()
            .unwrap_or_else(|_| fstart_arch::x86::boot::halt());
        Self {
            machine: Machine {
                chipset,
                geometry,
                region: BootRegion::plain(fstart_core::description::Range::new(base, size as u64)),
                boot_path: BootPath::Normal,
            },
            phase: Early,
        }
    }

    pub fn console<C: ConsoleDevice + 'static>(
        self,
        slot: &'static StaticConsole<C>,
        config: C::Config,
    ) -> Bootblock<B, Console> {
        let Self { mut machine, .. } = self;
        let Ok(mut console) = C::new(config) else {
            fstart_arch::x86::boot::halt()
        };
        if console.init().is_err() {
            fstart_arch::x86::boot::halt()
        }
        let console = slot.install(console);
        if B::Platform::CACHE_BIOS_WINDOW {
            machine.cache_bios_window();
        }
        // Both code and page walks still read flash. No SPI writes until DRAM.
        crate::debug_console::install::<B>(false);
        fstart_timestamp::add(fstart_timestamp::id::CONSOLE_READY);
        fstart_log::info!(
            "{} bootblock: entered ({} console ready)",
            B::Platform::NAME,
            C::NAME
        );
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        {
            use fstart_core::services::{FlashProtection, ProtectionAction};
            use fstart_stage::slot::ro::Start;
            // Observe the wake before any fallible slot work. The chipset
            // acknowledges it only after early init, even on a slot entry.
            let start = if machine.chipset.pending_s3() {
                machine.boot_path = BootPath::S3Resume;
                Start::Resume
            } else {
                Start::Reset
            };
            let config = machine.check("reset prolog", crate::boot::prolog());
            if let Some(update) = machine.check(
                "flash layout",
                crate::boot::Updates::from_prolog::<B>(machine.geometry, &config),
            ) {
                let protection = Sb::<B>::SPI.protection(
                    update.bios_size,
                    machine.chipset.chips().1.disable_spi_write_status(),
                );
                // SAFETY: pre-console init opened ECAM and the SPI decode.
                // The BSP owns the idle controller. Lock its range registers
                // before RO can enter another image, without writing flash.
                match unsafe { protection.protect(ProtectionAction::Install, update.protection) } {
                    Ok(_) => (),
                    Err(ServiceError::NotSupported) => {
                        fstart_log::warn!("unprotected development boot: field updates disabled")
                    }
                    Err(_) => machine.fail("protect RO"),
                }
            }
            // SAFETY: the boot CPU entered through this prolog, on its ROM
            // page tables. The linker keeps the handoff page outside our CAR.
            machine.region = if const { B::Platform::FSP.is_some() } {
                unsafe {
                    fstart_stage::slot::prolog::resolve_with::<crate::boot::IntelFspAssets>(
                        B::Platform::NAME,
                        start,
                        fstart_stage::slot::mapped::Rollback::Disabled,
                        |config| crate::boot::stages::<B>(machine.geometry, config),
                        &fstart_driver_rtc::Cmos,
                    )
                }
            } else {
                unsafe {
                    fstart_stage::slot::prolog::resolve(
                        B::Platform::NAME,
                        start,
                        fstart_stage::slot::mapped::Rollback::Disabled,
                        |config| crate::boot::stages::<B>(machine.geometry, config),
                        &fstart_driver_rtc::Cmos,
                    )
                }
            }
            .unwrap_or_else(|what| machine.fail(what));
            fstart_log::info!(
                "{}: running from {}",
                B::Platform::NAME,
                machine.region.label()
            );
        }
        // Stolen memory and the SATA mode are programmed in early init.
        let (northbridge, southbridge) = machine.chipset.chips_mut();
        crate::options::chipset(northbridge, southbridge);
        fstart_timestamp::add(fstart_timestamp::id::EARLY_INIT);
        let early = match BootblockChipset::early_init(&mut machine.chipset) {
            Err(Stop::Restart(restart)) => machine.restart(restart),
            early => early,
        };
        // Consume the southbridge indication exactly once, before board clock
        // programming. Resume work must not perturb retained DRAM frequency.
        let detected = machine.chipset.boot_path();
        if machine.region.handoff().is_some()
            && (machine.boot_path == BootPath::S3Resume) != (detected == BootPath::S3Resume)
        {
            crate::reset_failed_resume::<B>();
        }
        machine.boot_path = detected;
        // On a resume the input is for the OS.
        if machine.boot_path != BootPath::S3Resume {
            console.discard_input();
        }
        machine.check("early init", early);
        if machine.boot_path == BootPath::S3Resume
            && (!B::FACTS.memory_cache || !<ChipsetOf<B> as Chipset>::S3_RESUME)
        {
            machine.fail("S3 resume without a memory cache");
        }
        Bootblock {
            machine,
            phase: Console,
        }
    }
}

impl<B: IntelBoard> Bootblock<B, Console> {
    /// A board setup step may need a reset to latch its hardware settings.
    /// Keep the current boot's trial or recovery request across that reset.
    pub fn check<T>(&self, what: &str, result: Result<T, impl Into<Stop>>) -> T {
        self.machine.check(what, result)
    }

    pub fn train_memory(self) -> Bootblock<B, Trained> {
        let Self { mut machine, .. } = self;
        fstart_timestamp::add(fstart_timestamp::id::INITRAM_START);
        let windows = machine.check("bootstrap windows", machine.bootstrap_windows());
        let prepared = machine.chipset.prepare_memory(machine.boot_path, windows);
        machine.check("memory preparation", prepared);
        fstart_log::info!("{}: initializing DRAM", B::Platform::NAME);
        let trained = machine.dram_init();
        let training = machine.check("DRAM init", trained);
        Bootblock {
            machine,
            phase: Trained(training),
        }
    }
}

impl<B: IntelBoard> Machine<B> {
    fn bootstrap_windows(&self) -> Result<BootstrapWindows, ServiceError> {
        let window = |kind| -> Result<_, ServiceError> {
            let region = self.geometry.region(kind)?;
            Ok(region.base..region.end().ok_or(ServiceError::InvalidParam)?)
        };
        Ok(BootstrapWindows {
            postcar: window(RegionKind::BootstrapPostcar)?,
            ramstage: window(RegionKind::BootstrapMainstage)?,
            ffs: self.region.ffs,
        })
    }

    fn dram_init(&mut self) -> Result<Training, Stop> {
        use crate::memory_cache::{BANK_SIZE, EXTENT_SIZE, Journal, MappedRead, TrainingBuffers};
        if !B::FACTS.memory_cache {
            return self.train_uncached().map(|()| None);
        }
        let take = const {
            assert!(
                !B::FACTS.memory_cache || B::Platform::TRAINING_BUFFERS.is_some(),
                "the board asks for a training cache its platform does not have"
            );
            B::Platform::TRAINING_BUFFERS
        };
        let TrainingBuffers { cached, capture } =
            (take.and_then(|take| take())).ok_or(ServiceError::NotSupported)?;
        let key = crate::memory_cache::runtime_key::<B>(&self.chipset, self.region.ffs)?;
        let (firmware_base, firmware_size) = self.geometry.firmware()?;
        if firmware_size < EXTENT_SIZE as usize + 4096 {
            return Err(ServiceError::InvalidParam.into());
        }
        // The extent comes from linked board policy, not an unverified directory.
        let mut flash = unsafe { MappedRead::new(firmware_base as usize, EXTENT_SIZE as usize) };
        let cached = Journal::new(BANK_SIZE, EXTENT_SIZE)?
            .load(&mut flash, cached)?
            .map(|(_, record)| record)
            .filter(|record| record.key == key);
        // SAFETY: the one bootblock memory init on the BSP's CAR and stack.
        let length = unsafe {
            self.chipset.train_memory(
                self.boot_path,
                cached.as_ref().map(|record| record.payload()),
                &mut *capture,
            )
        }?;
        let captured = match length {
            Some(length) => Some(capture.get(..length).ok_or(ServiceError::HardwareError)?),
            // A CPU-only reset kept DRAM with its training, and so the store
            // that has it. The cache can hold an older one.
            None if self.boot_path == BootPath::WarmReset => {
                crate::memory_cache::kept_training(self.geometry, key, capture)
            }
            None => None,
        };
        Ok(Some(CachedTraining { key, captured }))
    }

    fn train_uncached(&mut self) -> Result<(), Stop> {
        if self.boot_path == BootPath::S3Resume {
            return Err(ServiceError::NotSupported.into());
        }
        // SAFETY: the one bootblock memory init on the BSP's CAR and stack.
        unsafe { self.chipset.train_memory(self.boot_path, None, &mut []) }.map(drop)
    }
}

impl<B: IntelBoard> Bootblock<B, Trained> {
    /// Finish the chipset now that DRAM works.
    pub fn post_dram(self) -> Bootblock<B, Dram> {
        let Self {
            mut machine,
            phase: Trained(training),
        } = self;
        fstart_timestamp::add(fstart_timestamp::id::POST_DRAM_INIT);
        let done = machine.chipset.post_dram();
        machine.check("post-DRAM init", done);
        fstart_timestamp::add(fstart_timestamp::id::INITRAM_END);
        fstart_log::info!("{}: DRAM ready", B::Platform::NAME);
        Bootblock {
            machine,
            phase: Dram(training),
        }
    }
}

impl<B: IntelBoard> Bootblock<B, Dram> {
    pub fn load_postcar(self) -> ! {
        let Self {
            mut machine,
            phase: Dram(training),
        } = self;
        match machine.load_postcar(training) {
            Ok(never) => match never {},
            Err(_) => machine.fail("postcar load"),
        }
    }
}

impl<B: IntelBoard> Machine<B> {
    fn load_postcar(
        &mut self,
        training: Training,
    ) -> Result<core::convert::Infallible, ServiceError> {
        let geometry = self.geometry;
        let boot_path = self.boot_path;
        let firmware_base = self.region.ffs.base;
        let firmware_size =
            usize::try_from(self.region.ffs.size).map_err(|_| ServiceError::InvalidParam)?;
        let postcar_load_addr = geometry.region(RegionKind::BootstrapPostcar)?.base;
        let ramstage_load_addr = geometry.region(RegionKind::BootstrapMainstage)?.base;
        let dram_end = geometry
            .region(RegionKind::BootstrapRam)?
            .end()
            .ok_or(ServiceError::InvalidParam)?;
        let ram_end = dram_end.min(self.chipset.ram_end()?);
        let mut store =
            crate::store::bootblock(geometry, ram_end, boot_path == BootPath::S3Resume)?;
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        crate::store::save_region(&mut store, &self.region, boot_path == BootPath::S3Resume)?;
        crate::store::move_timestamps(&mut store, TIMESTAMP_CAPACITY);
        crate::store::move_console(
            &mut store,
            crate::store::CONSOLE_LOG_CAPACITY,
            boot_path == BootPath::S3Resume,
        );
        self.chipset.publish_memory(&mut store)?;
        // A constant test, so boards without the cache link none of this.
        if B::FACTS.memory_cache
            && let Some(CachedTraining {
                key,
                captured: Some(payload),
            }) = training
        {
            let size = crate::memory_cache::Record::new(key, payload)?.encoded_size();
            let entry = store
                .add(fstart_store::tag::TRAINING, size, 3)
                .map_err(|_| ServiceError::InvalidParam)?;
            let pending = fstart_core::layout::Region {
                kind: RegionKind::FirmwareStore,
                base: store.address(&entry) as u64,
                size: entry.len() as u64,
            };
            // Only cold/warm initialization captures, after the driver's RAM test.
            // SAFETY: the store owns this DRAM entry; the platform's CAR
            // capture remains borrowed and immutable until it is copied.
            // write_back(&store) below covers this entry before CAR teardown.
            unsafe { crate::memory_cache::publish_pending(pending, key, payload)? };
        }

        if self.region.handoff().is_none() {
            fstart_log::info!(
                "boot trust: development-integrity; RO root and rollback enforcement not established"
            );
        }
        // FSP-T caches the flash. Another range could flush the caches, which
        // still hold the stack.
        if <B::Platform as crate::IntelPlatform>::FSP
            .and_then(|fsp| fsp.temp_ram)
            .is_none()
        {
            fstart_arch::x86::boot::enable_boot_media_rom_cache();
        }
        fstart_timestamp::add(fstart_timestamp::id::VERIFY_BOOT_ROOT);
        // SAFETY: `self.region.ffs` is the selected flash window mapped below 4 GiB.
        let (media, locator_bytes, root) =
            unsafe { crate::boot::authenticate_bootblock_root(self.region.ffs) }?;
        if B::FACTS.memory_cache
            && let Some(CachedTraining { key, .. }) = training
            && crate::memory_cache::runtime_key::<B>(&self.chipset, self.region.ffs)? != key
        {
            return Err(ServiceError::HardwareError);
        }
        use fstart_ffs::root::BootstrapRole;
        let stage = |role| {
            root.descriptors()
                .iter()
                .flatten()
                .find(|stage| stage.role == role)
        };
        let (Some(postcar), Some(ramstage)) = (
            stage(BootstrapRole::Postcar),
            stage(BootstrapRole::Mainstage),
        ) else {
            return Err(ServiceError::InvalidParam);
        };
        let postcar_window = crate::boot::bootstrap_window(
            postcar,
            BootstrapRole::Postcar,
            postcar_load_addr,
            ram_end,
            geometry,
        )?;
        crate::boot::bootstrap_window(
            ramstage,
            BootstrapRole::Mainstage,
            ramstage_load_addr,
            ram_end,
            geometry,
        )?;
        let reserved = crate::boot::running_reservations(geometry)?;
        fstart_timestamp::add(fstart_timestamp::id::LOAD_POSTCAR);
        let verified = crate::boot::load_stage_with_cache(
            &media,
            postcar,
            postcar_window,
            &reserved,
            &mut store,
            boot_path == BootPath::S3Resume,
            const { fstart_stage::boot::codec(crate::compression::POSTCAR) },
        )?;
        let boot_flags = if boot_path == BootPath::S3Resume {
            fstart_arch::x86::boot::car_teardown::BOOT_FLAG_S3_RESUME
        } else {
            0
        };
        let (bios_base, bios_size) = geometry.firmware()?;
        let published = unsafe {
            fstart_arch::x86::boot::car_teardown::write_postcar_stash(
                ram_end,
                bios_base,
                bios_size as u64,
                fstart_arch::x86::boot::car_teardown::PostcarBootContext {
                    image_base: firmware_base,
                    image_size: firmware_size as u64,
                    descriptor: ramstage.encode(),
                    directory: root.directory().encode(),
                    image_family: root.root().image_family,
                    security_version: root.root().security_version,
                    locator: locator_bytes,
                    boot_flags,
                    log_level: fstart_log::option::value(fstart_log::max_level()),
                },
            )
        };
        if !published {
            return Err(ServiceError::HardwareError);
        }
        fstart_log::info!(
            "jumping to {} at {:#x}",
            crate::POSTCAR_STAGE_NAME,
            verified.entry()
        );
        crate::store::write_back(&store);
        fstart_arch::x86::boot::jump_to(verified.entry())
    }
}
