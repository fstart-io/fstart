//! Intel CAR bootblock phases: console, memory training/recovery, DMI/PM,
//! authenticated bootstrap and retained stage publication.
//!
//! The board's bootblock `main` calls the phases in order and does its own
//! work between them. Each phase is a state transition, so a phase cannot
//! run before the one it depends on:
//!
//! ```ignore
//! let bb = Bootblock::<Board>::enter();
//! // board: decode/route the console
//! let bb = bb.console(&CONSOLE, console_config());
//! // board: make the SPDs reachable
//! let mut bb = bb.train_memory().post_dram();
//! // board: devices that need trained DRAM or the SPD branch
//! bb.load_postcar()
//! ```
//!
//! A phase that fails halts, or on an S3 resume resets cleanly instead of
//! booting over retained state.

use crate::{
    BootPath, BootblockChipset, Chipset, ChipsetOf, IntelBoard, IntelPlatform,
    IntelSouthbridgeDriver, IntelStages, chipset::BootstrapWindows,
};
use fstart_core::layout::RegionKind;
use fstart_core::services::{ConsoleDevice, ServiceError};
use fstart_log::StaticConsole;

/// Boot timestamps until the firmware store exists, in CAR.
#[repr(C, align(8))]
struct CarTimestamps([u8; fstart_timestamp::table_size(32)]);
static mut CAR_TIMESTAMPS: CarTimestamps = CarTimestamps([0; fstart_timestamp::table_size(32)]);

/// Capacity of the store's timestamp table for the whole boot.
const TIMESTAMP_CAPACITY: usize = 96;

type Nb<B> = <ChipsetOf<B> as Chipset>::Northbridge;
type Sb<B> = <ChipsetOf<B> as Chipset>::Southbridge;

/// Chipset decode only: no console, no DRAM.
pub struct Early;
/// The console is up and the boot path is known.
pub struct Console;
/// DRAM is trained or recovered; DMI and the post-DRAM chipset setup have
/// not run.
pub struct Trained(Training);
/// DRAM and the chipset are ready for the next stage.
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

    fn check<T>(&self, what: &str, result: Result<T, ServiceError>) -> T {
        result.unwrap_or_else(|_| self.fail(what))
    }

    /// Cache the BIOS window write-protect for the rest of the bootblock, on
    /// platforms whose cache-as-RAM entry leaves the ROM uncached.
    fn cache_bios_window(&self) -> bool {
        let (base, size) = self.check("BIOS cache window", self.geometry.firmware());
        // SAFETY: the BSP owns CAR and no AP is running. The window is the
        // linked BIOS region, which the chipset's early init decoded.
        match unsafe { fstart_arch::x86::mtrr::cache_car_bios_window(base, size as u64) } {
            Ok(()) => {
                fstart_log::debug!("XIP: BIOS window {:#x} (+{:#x}) cached WP", base, size);
                true
            }
            Err(_) => {
                fstart_log::warn!("XIP: BIOS WP cache unavailable; continuing without it");
                false
            }
        }
    }
}

/// Move the entry page tables off flash into CAR so bootblock `--debug
/// flash-console` can program SPI flash without page walks hitting the busy
/// chip. The original ROM CR3 is saved and restored right before jumping to
/// postcar so `_car_teardown` never runs on CAR-resident page tables.
#[cfg(all(feature = "flash-console", feature = "bundle", target_arch = "x86_64"))]
static SAVED_ROM_CR3: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

#[cfg(all(feature = "flash-console", feature = "bundle", target_arch = "x86_64"))]
fn car_page_tables<B: IntelBoard>() -> bool {
    use core::sync::atomic::Ordering;
    use fstart_arch::x86::boot::paging::{copy_entry_tables, load_cr3, read_cr3};
    let Some(tables) = B::Platform::bootblock_car_page_tables() else {
        return false;
    };
    let original = read_cr3();
    // SAFETY: `tables` is exclusive, identity-mapped CAR BSS, and CR3 is
    // restored to `original` before postcar tears down CAR.
    match unsafe { copy_entry_tables(tables) } {
        Some(root) => {
            SAVED_ROM_CR3.store(original, Ordering::Release);
            load_cr3(root);
            true
        }
        None => false,
    }
}

#[cfg(not(all(feature = "flash-console", feature = "bundle", target_arch = "x86_64")))]
fn car_page_tables<B: IntelBoard>() -> bool {
    false
}

#[cfg(all(feature = "flash-console", feature = "bundle", target_arch = "x86_64"))]
fn restore_rom_page_tables() {
    use core::sync::atomic::Ordering;
    let original = SAVED_ROM_CR3.swap(0, Ordering::AcqRel);
    if original != 0 {
        fstart_arch::x86::boot::paging::load_cr3(original);
    }
}

#[cfg(not(all(feature = "flash-console", feature = "bundle", target_arch = "x86_64")))]
fn restore_rom_page_tables() {}

/// [`Machine::fail`], once per board rather than once per phase.
#[inline(never)]
fn fail<B: IntelBoard>(chipset: &ChipsetOf<B>, path: BootPath, what: &str) -> ! {
    fstart_log::error!("{} bootblock: {} failed", B::Platform::NAME, what);
    if path == BootPath::S3Resume {
        fstart_log::error!(
            "{}: invalid retained boot state; resetting cleanly",
            B::Platform::NAME
        );
        chipset.reset(true);
    }
    fstart_arch::x86::boot::halt()
}

impl<B: IntelBoard> Bootblock<B, Early> {
    /// Start the boot timestamps in CAR, bind the chipset from the board's
    /// configuration and open the decode windows the console needs.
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
        Self {
            machine: Machine {
                chipset,
                geometry,
                boot_path: BootPath::Normal,
            },
            phase: Early,
        }
    }

    /// Bring up the console, finish the chipset's early init and consume the
    /// boot path indication.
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
        slot.install(console);
        let bios_cached = if B::Platform::CACHE_BIOS_WINDOW {
            machine.cache_bios_window()
        } else {
            true
        };
        // Platforms with ample CAR copy entry page tables to CAR BSS and WP-cache
        // the BIOS window so XipImage warming keeps flash-console writes off ROM.
        let flash_log = bios_cached && car_page_tables::<B>();
        crate::debug_console::install::<B>(flash_log);
        fstart_timestamp::add(fstart_timestamp::id::CONSOLE_READY);
        fstart_log::info!(
            "{} bootblock: entered ({} console ready)",
            B::Platform::NAME,
            C::NAME
        );
        // Stolen memory and the SATA mode are programmed in early init.
        let (northbridge, southbridge) = machine.chipset.chips_mut();
        crate::options::chipset(northbridge, southbridge);
        fstart_timestamp::add(fstart_timestamp::id::EARLY_INIT);
        let early = BootblockChipset::early_init(&mut machine.chipset);
        // Consume the southbridge indication exactly once, before board clock
        // programming. Resume work must not perturb retained DRAM frequency.
        machine.boot_path = machine.chipset.boot_path();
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
    /// Train DRAM, or replay the cached training. The SPDs must be
    /// reachable on the southbridge's SMBus.
    pub fn train_memory(self) -> Bootblock<B, Trained> {
        let Self { mut machine, .. } = self;
        fstart_timestamp::add(fstart_timestamp::id::INITRAM_START);
        let prepared = machine
            .bootstrap_windows()
            .and_then(|windows| machine.chipset.prepare_memory(windows));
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
        })
    }

    fn dram_init(&mut self) -> Result<Training, ServiceError> {
        use crate::memory_cache::{BANK_SIZE, EXTENT_SIZE, Journal, MappedRead, TrainingBuffers};
        if !B::FACTS.memory_cache {
            return self.train_uncached().map(|()| None);
        }
        let TrainingBuffers { cached, capture } =
            B::Platform::training_buffers().ok_or(ServiceError::NotSupported)?;
        let key = crate::memory_cache::runtime_key::<B>(&self.chipset, self.geometry)?;
        let (firmware_base, firmware_size) = self.geometry.firmware()?;
        if firmware_size < EXTENT_SIZE as usize + 4096 {
            return Err(ServiceError::InvalidParam);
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

    /// Train without a cache; a resume needs one.
    fn train_uncached(&mut self) -> Result<(), ServiceError> {
        if self.boot_path == BootPath::S3Resume {
            return Err(ServiceError::NotSupported);
        }
        // SAFETY: the one bootblock memory init on the BSP's CAR and stack.
        unsafe { self.chipset.train_memory(None, &mut []) }.map(drop)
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
    /// Open the store in DRAM, authenticate the boot root, load postcar and
    /// jump to it.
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
        let (firmware_base, firmware_size) = geometry.firmware()?;
        let postcar_load_addr = geometry.region(RegionKind::BootstrapPostcar)?.base;
        let ramstage_load_addr = geometry.region(RegionKind::BootstrapMainstage)?.base;
        let dram_end = geometry
            .region(RegionKind::BootstrapRam)?
            .end()
            .ok_or(ServiceError::InvalidParam)?;
        let ram_end = dram_end.min(self.chipset.ram_end()?);
        let mut store =
            crate::store::bootblock(geometry, ram_end, boot_path == BootPath::S3Resume)?;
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

        fstart_log::info!(
            "boot trust: development-integrity; RO root and rollback enforcement not established"
        );
        // FSP-T caches the flash. Another range could flush the caches, which
        // still hold the stack.
        if <B::Platform as crate::IntelPlatform>::FSP
            .and_then(|fsp| fsp.temp_ram)
            .is_none()
        {
            fstart_arch::x86::boot::enable_boot_media_rom_cache();
        }
        let media = unsafe {
            fstart_core::services::boot_media::MemoryMapped::from_raw_addr(
                firmware_base,
                firmware_size,
            )
        };
        let locator = unsafe {
            fstart_core::ffs::locator::LocatorRef::read_volatile(fstart_stage::locator_bytes())
        }
        .ok_or(ServiceError::InvalidParam)?
        .value();
        if locator.image_offset != 0 || !locator.media().validate(firmware_size as u64) {
            return Err(ServiceError::InvalidParam);
        }
        let mut locator_bytes = [0; fstart_core::ffs::locator::LOCATOR_SIZE];
        locator.write_to(&mut locator_bytes);
        fstart_timestamp::add(fstart_timestamp::id::VERIFY_BOOT_ROOT);
        let root = fstart_stage::root::authenticate_boot_root(&locator_bytes, &media)
            .map_err(|_| ServiceError::HardwareError)?;
        if B::FACTS.memory_cache
            && let Some(CachedTraining { key, .. }) = training
            && crate::memory_cache::runtime_key::<B>(&self.chipset, geometry)? != key
        {
            return Err(ServiceError::HardwareError);
        }
        let [Some(postcar), Some(ramstage)] = root.descriptors() else {
            return Err(ServiceError::InvalidParam);
        };
        let postcar_window = crate::boot::bootstrap_window(
            postcar,
            fstart_ffs::root::BootstrapRole::Postcar,
            postcar_load_addr,
            ram_end,
            geometry,
        )?;
        crate::boot::bootstrap_window(
            ramstage,
            fstart_ffs::root::BootstrapRole::Mainstage,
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
        let published = unsafe {
            fstart_arch::x86::boot::car_teardown::write_postcar_stash(
                ram_end,
                firmware_base,
                firmware_size as u64,
                fstart_arch::x86::boot::car_teardown::PostcarBootContext {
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
        restore_rom_page_tables();
        fstart_arch::x86::boot::jump_to(verified.entry())
    }
}
