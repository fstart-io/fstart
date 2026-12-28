//! Intel CAR platforms: typed chipset pairings and the phases a board's
//! stage `main`s call.
//!
//! Pairings supply hardware types and constants. The order inside a phase
//! (DRAM training, DMI, S3 decisions) lives once here; the order of the
//! phases and the board's work between them lives in the board's
//! `src/bin/{bootblock,postcar,ramstage}.rs`.

#![no_std]

/// SMBIOS Type 0 release date selected by fbuild, defaulting to the build date.
pub const SMBIOS_RELEASE_DATE: &str = env!("FSTART_SMBIOS_DATE");

extern crate ufmt;

pub mod acpi;
pub mod tables;

pub mod debug_console;
pub mod facts;
pub mod memory_cache;

/// How the FFS stores what this platform's stages load. The host plan
/// compresses each image with its constant and the stage loading it passes
/// `codec` of the same constant, so a stage links only the decoders it uses.
/// Ramstage compression is resolved per board in
/// [`facts::BoardFacts::ramstage_compression`].
pub mod compression {
    use fstart_core::Compression;
    /// Postcar, loaded by the bootblock: stored, so the bootblock links no
    /// decoder.
    pub const POSTCAR: Compression = Compression::None;
    /// The payload's files, loaded by the ramstage.
    pub const PAYLOAD: Compression = Compression::Lz4;
}

pub use facts::{IntelBoardFacts, IntelPlatform, IntelPlatformConfig};
#[cfg(feature = "host")]
pub mod host;
#[cfg(feature = "bundle")]
#[doc(hidden)]
pub use fstart_arch as arch_runtime;
#[cfg(feature = "bundle")]
#[doc(hidden)]
pub use fstart_core as core_runtime;
#[cfg(feature = "bundle-smm")]
#[doc(hidden)]
pub use fstart_driver_intel as driver_intel_runtime;
#[cfg(feature = "bundle")]
#[doc(hidden)]
pub use fstart_log as log_runtime;
#[cfg(feature = "bundle-smm")]
pub use fstart_smm as smm;
#[cfg(feature = "bundle")]
#[doc(hidden)]
pub use fstart_stage as stage_runtime;
#[cfg(feature = "host")]
pub use host::Plan;

/// Declare a board-owned stage `main`: `fstart_platform_intel::entry!(main);`.
/// The bootblock, which the CPU enters at the reset vector, adds it:
/// `entry!(main, reset_vector);`, and on a platform with an FSP the processor
/// driver: `entry!(main, reset_vector, fsp: skylake_sp);`. Dependency names stay
/// inside the platform.
#[macro_export]
macro_rules! entry {
    ($main:path) => {
        $crate::stage_runtime::stage_bin!(main: $main);
    };
    ($main:path, reset_vector) => {
        $crate::stage_runtime::stage_bin!(main: $main);
        $crate::arch_runtime::x86_reset_entry!();
    };
    ($main:path, reset_vector, fsp: $cpu:path) => {
        $crate::entry!($main, reset_vector);
        const _: () = {
            use $cpu as cpu;
            /// The reset path finds the configuration of FSP-T by this name.
            #[unsafe(export_name = "_fsp_t_upd")]
            static FSP_T_UPD: cpu::TempRamConfig = cpu::TEMP_RAM_CONFIG;
        };
    };
}

/// Declare a standard Intel postcar stage binary.
///
/// Boards with a serial console pass `(Board, ConsoleType, console_config)`;
/// boards without a fixed serial port pass `(Board)` to use `NoConsole`.
#[macro_export]
macro_rules! postcar_bin {
    ($board:ty $(,)?) => {
        static CONSOLE: $crate::log_runtime::StaticConsole<
            $crate::core_runtime::services::NoConsole,
        > = $crate::log_runtime::StaticConsole::new();

        $crate::entry!(main);

        fn main() -> ! {
            $crate::postcar::run::<$board, _>(&CONSOLE, ())
        }
    };
    ($board:ty, $console:ty, $config:expr $(,)?) => {
        static CONSOLE: $crate::log_runtime::StaticConsole<$console> =
            $crate::log_runtime::StaticConsole::new();

        $crate::entry!(main);

        fn main() -> ! {
            $crate::postcar::run::<$board, _>(&CONSOLE, $config)
        }
    };
}

/// Declare the default Intel ICH SMM handler binary (APMC/ACPI, TCO, GPE).
/// Boards with custom EC/dock SMI handling use `fstart_platform_intel::smm::smm_bin!`
/// directly with their own handler.
#[macro_export]
macro_rules! smm_default_bin {
    () => {
        $crate::smm::smm_bin!(handler: $crate::driver_intel_runtime::southbridge::smi::handle);
    };
}

/// Reject a platform that cannot train memory because no DIMM slots were wired.
const fn require_spd_addresses(addresses: [u8; 4]) {
    assert!(
        addresses[0] != 0 || addresses[1] != 0 || addresses[2] != 0 || addresses[3] != 0,
        "the board must wire its DIMMs: spd_addresses()"
    );
}

#[cfg(target_arch = "x86_64")]
pub mod alderlake_p;
pub mod baytrail;
pub mod gm45;
pub mod gm965;
pub mod haswell;
pub mod i945;
pub mod ironlake;
pub mod layout;
pub mod legacy_cpu;
pub mod pineview;
pub mod sandybridge;
pub mod skylake;
#[cfg(target_arch = "x86_64")]
pub mod skylake_sp;

/// Shared IGD display bring-up types used by board display policy.
pub use fstart_driver_intel::igd;

#[cfg(any(test, feature = "bundle"))]
mod acpi_bars;
#[cfg(feature = "bundle")]
mod boot;
#[cfg(feature = "bundle")]
pub mod bootblock;
#[cfg(all(feature = "bundle", target_arch = "x86_64"))]
mod fsp;
#[cfg(feature = "bundle")]
mod memory_info;
#[cfg(feature = "bundle")]
pub mod options;
#[cfg(any(feature = "bundle", all(feature = "host", not(target_os = "none"))))]
mod pci;
#[cfg(feature = "bundle")]
pub mod postcar;
#[cfg(feature = "bundle")]
pub mod ramstage;
#[cfg(feature = "bundle")]
mod store;
#[cfg(any(test, feature = "bundle"))]
pub mod tpm;
#[cfg(all(feature = "bundle", target_arch = "x86_64"))]
mod xeon_sp;

#[cfg(feature = "bundle")]
pub use fstart_driver_intel::{BootPath, IntelNorthbridgeDriver, IntelSouthbridgeDriver};

/// Whether the mounted FFS carries a standalone `FSMM` handler image (`smm.bin`).
#[cfg(feature = "bundle")]
#[must_use]
pub fn has_smm_image() -> bool {
    fstart_stage::has_ffs_asset(fstart_core::ffs::SMM_IMAGE_ASSET)
}

// ---------------------------------------------------------------------------
// Chipset and board contracts
// ---------------------------------------------------------------------------

/// An Intel hardware binding driven by the shared flow below. Legacy chipset
/// pairs take a board-selected CPU-package parameter; newer platforms can
/// supply their CPU family directly. The family flow is not duplicated.
#[cfg(feature = "bundle")]
pub trait IntelEarlyPlatform:
    Sized
    + IntelPlatform<
        Config: IntelChipsetConfig<
            Northbridge = Self::Northbridge,
            Southbridge = Self::Southbridge,
        >,
    >
{
    /// Reset from postcar, where chipset objects have not been constructed.
    fn reset_failed_postcar_resume() -> ! {
        fstart_arch::x86::boot::system_reset(true)
    }
    /// The bootblock caches the BIOS window write-protect itself, once the
    /// chipset decodes it: the platform's cache-as-RAM entry (Intel enhanced
    /// NEM) leaves the ROM uncached while it fills CAR. The other entries
    /// cache the ROM themselves.
    const CACHE_BIOS_WINDOW: bool = false;
    /// Take platform-owned CAR scratch once for cached input and new training.
    /// A cache-capable platform supplies its own workspace; the common flow
    /// only borrows slices and never selects or allocates a payload size.
    fn training_buffers() -> Option<crate::memory_cache::TrainingBuffers<'static>> {
        None
    }
    /// Take platform-owned CAR storage for early bootblock console logs before
    /// DRAM is trained. Platforms with tight CAR (e.g. 32 KiB legacy CPUs)
    /// leave this `None` and begin recording once DRAM and the firmware store
    /// are up.
    #[cfg(feature = "bundle")]
    fn bootblock_car_log() -> Option<&'static mut [u8]> {
        None
    }
    /// Take platform-owned CAR storage for a copy of the bootblock's entry
    /// page tables so `--debug flash-console` can program SPI flash without
    /// page-table walks hitting the busy flash chip. Only platforms with
    /// ample CAR space (e.g. Skylake 256 KiB CAR) opt in.
    #[cfg(all(feature = "flash-console", feature = "bundle", target_arch = "x86_64"))]
    fn bootblock_car_page_tables()
    -> Option<&'static mut fstart_arch::x86::boot::paging::EntryTables> {
        None
    }
    type Northbridge: IntelNorthbridgeDriver;
    type Southbridge: IntelSouthbridgeDriver;
    /// Train DRAM, or replay `cached`, and report the bytes captured, if any.
    /// A chipset that trains from the SPDs on the southbridge's SMBus calls
    /// [`train_from_spds`].
    fn train_memory(
        northbridge: &mut Self::Northbridge,
        southbridge: &mut Self::Southbridge,
        cached: Option<&[u8]>,
        capture: &mut [u8],
    ) -> Result<Option<usize>, fstart_core::services::ServiceError>;
    /// The SPI controller the memory cache and the flash console write
    /// through. A PCH whose SPI controller is its own PCI function
    /// overrides this.
    ///
    /// # Safety
    /// As [`CacheSpi::new`](fstart_driver_intel::southbridge::spi::CacheSpi::new).
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    unsafe fn cache_flash(
        extent: fstart_driver_intel::southbridge::spi::FlashExtent,
    ) -> Result<fstart_driver_intel::southbridge::spi::CacheSpi, fstart_core::services::ServiceError>
    {
        // SAFETY: the caller's contract.
        unsafe { fstart_driver_intel::southbridge::spi::CacheSpi::new(extent) }
    }

    /// Initialize the silicon in the ramstage before PCI is enumerated, for a
    /// platform whose vendor firmware does it.
    fn init_silicon(
        _northbridge: &mut Self::Northbridge,
        _southbridge: &mut Self::Southbridge,
    ) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }
    /// PCI is enumerated and its resources are assigned.
    fn pci_enumerated(
        _northbridge: &mut Self::Northbridge,
    ) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }
    /// The chipset is locked and only the payload is left.
    fn leave_firmware(
        _northbridge: &mut Self::Northbridge,
    ) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }
}

/// What the ramstage needs of a platform once PCI is enumerated: its devices,
/// CPUs, SMM and ACPI tables.
#[cfg(feature = "bundle")]
pub trait IntelRamstagePlatform:
    IntelEarlyPlatform<
        Northbridge: fstart_arch::x86::cpu::intel::smm::SmramControl
                         + NorthbridgeAcpi<<Self as IntelEarlyPlatform>::Northbridge>,
        Southbridge: fstart_arch::x86::cpu::intel::smm::SmiControl
                         + SouthbridgeAcpi<<Self as IntelEarlyPlatform>::Southbridge>,
    >
{
    /// Re-run native display init (modeset + OpRegion) on the S3 resume path.
    /// Chipsets whose OS display driver restores the screen leave this false
    /// so resume skips the modeset flicker.
    const RESUME_DISPLAY_INIT: bool;
    /// Haswell loads microcode a second time after SMBASE relocation, before
    /// general model setup. Older CPUs enable alternative SMRR during setup.
    const RELOCATE_BEFORE_CPU_INIT: bool = false;
    /// GSI0, rather than LAPIC LINT0, delivers the 8259 output.
    const IOAPIC_VIRTUAL_WIRE: bool = false;
    /// Initialize the chipset's devices once PCI allocation placed their
    /// BARs. A platform whose southbridge devices need the northbridge's
    /// (HDA's display codec) overrides this.
    fn init_devices(
        northbridge: &mut Self::Northbridge,
        southbridge: &mut Self::Southbridge,
        _pci: &fstart_pci::PciEcam,
    ) -> Result<(), fstart_core::services::ServiceError> {
        northbridge.post_dram_init()?;
        southbridge.post_dram_init()
    }
    /// CPU family driver for MP bring-up; also supplies the CPU-model facts
    /// the shared SMM installer needs.
    #[cfg(feature = "bundle")]
    type Cpu: fstart_arch::x86::mp::CpuDriver + fstart_arch::x86::cpu::intel::smm::SmmCpu;
    #[cfg(feature = "bundle")]
    fn cpu_driver(
        microcode: Option<&'static [u8]>,
        northbridge: &Self::Northbridge,
        southbridge: &Self::Southbridge,
    ) -> Self::Cpu;
}

/// [`IntelEarlyPlatform::train_memory`] of a northbridge that trains from the
/// SPDs on the southbridge's SMBus
/// ([`MemoryInit`](fstart_core::services::MemoryInit)).
#[cfg(feature = "bundle")]
pub(crate) fn train_from_spds<N, S>(
    northbridge: &mut N,
    southbridge: &mut S,
    cached: Option<&[u8]>,
    capture: &mut [u8],
) -> Result<Option<usize>, fstart_core::services::ServiceError>
where
    N: for<'a> fstart_core::services::MemoryInit<
            Input<'a> = fstart_driver_intel::SpdTraining<'a>,
            Output = Option<usize>,
        >,
    S: IntelSouthbridgeDriver,
{
    let smbus = southbridge
        .smbus_mut()
        .ok_or(fstart_core::services::ServiceError::NotInitialized)?;
    northbridge.bring_up(fstart_driver_intel::SpdTraining {
        smbus,
        cached,
        capture,
    })
}

/// ACPI contribution required of a northbridge driver.
#[cfg(feature = "bundle")]
pub trait NorthbridgeAcpi<NB: IntelNorthbridgeDriver>:
    fstart_acpi::device::AcpiDevice<Config = NB::Config>
{
}
#[cfg(feature = "bundle")]
impl<NB, T> NorthbridgeAcpi<NB> for T
where
    NB: IntelNorthbridgeDriver,
    T: fstart_acpi::device::AcpiDevice<Config = NB::Config>,
{
}

/// ACPI contribution required of a southbridge driver.
#[cfg(feature = "bundle")]
pub trait SouthbridgeAcpi<SB: IntelSouthbridgeDriver>:
    fstart_driver_intel::namespace::SouthbridgeAcpi + fstart_acpi::platform::X86PlatformProvider
{
}
#[cfg(feature = "bundle")]
impl<SB, T> SouthbridgeAcpi<SB> for T
where
    SB: IntelSouthbridgeDriver,
    T: fstart_driver_intel::namespace::SouthbridgeAcpi + fstart_acpi::platform::X86PlatformProvider,
{
}

/// Built chipset policy: the derived driver configs and the CPU population.
#[cfg(feature = "bundle")]
pub trait IntelChipsetConfig: IntelPlatformConfig {
    type Northbridge: IntelNorthbridgeDriver;
    type Southbridge: IntelSouthbridgeDriver;
    fn northbridge(&'static self)
    -> &'static <Self::Northbridge as IntelNorthbridgeDriver>::Config;
    fn southbridge(&'static self)
    -> &'static <Self::Southbridge as IntelSouthbridgeDriver>::Config;
}

/// A board on an Intel CAR platform: its hardware binding and facts. The
/// board's stage `main`s drive [`bootblock`], [`postcar`] and the [`ramstage`] up
/// to the PCI scan.
#[cfg(feature = "bundle")]
pub trait IntelBoard: IntelBoardFacts<Platform: IntelEarlyPlatform> + 'static {}
#[cfg(feature = "bundle")]
impl<B> IntelBoard for B where B: IntelBoardFacts<Platform: IntelEarlyPlatform> + 'static {}

/// An [`IntelBoard`] whose platform drives the whole [`ramstage`].
#[cfg(feature = "bundle")]
pub trait IntelRamstageBoard: IntelBoardFacts<Platform: IntelRamstagePlatform> + 'static {}
#[cfg(feature = "bundle")]
impl<B> IntelRamstageBoard for B where B: IntelBoardFacts<Platform: IntelRamstagePlatform> + 'static {}

/// FFS name of the DRAM mainstage.
pub const RAMSTAGE_NAME: &str = "ramstage";

/// Canonical role name (see `fstart_core::stage::POSTCAR_STAGE_NAME`):
/// all Intel CAR boards insert a stage with this name between bootblock and
/// ramstage. `fbuild` selects the postcar entry by it.
/// It names a stage *role*, not a board registry.
pub use fstart_core::stage::POSTCAR_STAGE_NAME;
