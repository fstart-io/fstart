#![no_std]

/// SMBIOS Type 0 release date selected by fbuild, defaulting to the build date.
pub const SMBIOS_RELEASE_DATE: &str = env!("FSTART_SMBIOS_DATE");

extern crate ufmt;

pub mod acpi;
#[cfg(target_arch = "x86_64")]
pub mod alderlake_p;
pub mod tables;

pub mod debug_console;
pub mod facts;
pub mod memory_cache;

pub mod compression {
    use fstart_core::Compression;
    /// Stored so the bootblock links no decoder.
    pub const POSTCAR: Compression = Compression::None;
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
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        $crate::stage_runtime::stage_bin!(main_handoff: __fstart_bootblock);
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        fn __fstart_bootblock(handoff: usize) -> ! {
            $crate::stage_runtime::slot::prolog::set_entry_handoff(handoff);
            $main()
        }
        #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
        $crate::stage_runtime::stage_bin!(main: $main);
        $crate::arch_runtime::x86_reset_entry!();
    };
    ($main:path, reset_vector, fsp: $cpu:path) => {
        $crate::entry!($main, reset_vector);
        const _: () = {
            use $cpu as cpu;
            /// The reset path finds the configuration of FSP-T by this name.
            #[unsafe(link_section = ".rodata.fsp_t_upd")]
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

const fn require_spd_addresses(addresses: [u8; 4]) {
    assert!(
        addresses[0] != 0 || addresses[1] != 0 || addresses[2] != 0 || addresses[3] != 0,
        "the board must wire its DIMMs: spd_addresses()"
    );
}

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

pub use fstart_driver_intel::igd;

#[cfg(any(test, feature = "bundle"))]
mod acpi_bars;
#[cfg(feature = "bundle")]
mod boot;
#[cfg(feature = "bundle")]
pub mod bootblock;
#[cfg(feature = "bundle")]
mod chipset;
#[cfg(all(feature = "bundle", target_arch = "x86_64"))]
mod fsp;
#[cfg(feature = "bundle")]
mod memory_info;
#[cfg(feature = "bundle")]
mod mp;
#[cfg(feature = "bundle")]
pub mod options;
#[cfg(any(feature = "bundle", all(feature = "host", not(target_os = "none"))))]
mod pci;
#[cfg(feature = "bundle")]
pub mod postcar;
#[cfg(feature = "bundle")]
pub mod ramstage;
#[cfg(feature = "bundle")]
mod restart;
#[cfg(feature = "bundle")]
mod store;
#[cfg(any(test, feature = "bundle"))]
pub mod tpm;

#[cfg(feature = "bundle")]
pub(crate) use chipset::{BootblockChipset, Chipset, RamstageChipset};
#[cfg(feature = "bundle")]
pub use fstart_driver_intel::{BootPath, IntelNorthbridgeDriver, IntelSouthbridgeDriver};

/// Whether the mounted FFS carries a standalone `FSMM` handler image (`smm.bin`).
#[cfg(feature = "bundle")]
#[must_use]
pub fn has_smm_image() -> bool {
    fstart_stage::has_ffs_asset(fstart_core::ffs::SMM_IMAGE_ASSET)
}

/// What the stages need of a platform: its chipset, and the storage the
/// bootblock has in its cache-as-RAM.
#[cfg(feature = "bundle")]
pub trait IntelStages: IntelPlatform<Config: IntelChipsetConfig> {
    type Chipset: BootblockChipset<Config = Self::Config> + RamstageChipset;
    /// The bootblock caches the BIOS window write-protect itself, once the
    /// chipset decodes it: the platform's cache-as-RAM entry (Intel enhanced
    /// NEM) leaves the ROM uncached while it fills CAR. The other entries
    /// cache the ROM themselves.
    const CACHE_BIOS_WINDOW: bool;
    /// Take the CAR scratch for cached and new training, on a platform that can
    /// keep its training ([`IntelBoardFacts::memory_cache`](crate::IntelBoardFacts)).
    const TRAINING_BUFFERS: Option<crate::memory_cache::TakeTrainingBuffers>;
    /// Take platform-owned CAR storage for early bootblock console logs before
    /// DRAM is trained. Platforms with tight CAR (e.g. 32 KiB legacy CPUs)
    /// leave this `None` and begin recording once DRAM and the firmware store
    /// are up.
    #[cfg(feature = "bundle")]
    fn bootblock_car_log() -> Option<&'static mut [u8]> {
        None
    }
}

/// Reset cleanly from a stage without a chipset, for a boot that may be an S3
/// resume and cannot go on.
#[cfg(feature = "bundle")]
pub(crate) fn reset_failed_resume<B: IntelBoard>() -> ! {
    <ChipsetOf<B> as Chipset>::Southbridge::reset_failed_resume()
}

/// The part of the boot flash at `extent`, for the firmware to write.
///
/// # Safety
/// As [`CacheSpi::new`](fstart_driver_intel::southbridge::spi::CacheSpi::new).
#[cfg(feature = "bundle")]
pub(crate) unsafe fn mutable_flash<B: IntelBoard>(
    extent: fstart_driver_intel::southbridge::spi::FlashExtent,
) -> Result<fstart_driver_intel::southbridge::spi::CacheSpi, fstart_core::services::ServiceError> {
    let host = <ChipsetOf<B> as Chipset>::Southbridge::SPI;
    // SAFETY: the caller's contract.
    unsafe { fstart_driver_intel::southbridge::spi::CacheSpi::new(host, extent) }
}

/// Train DRAM from the SPDs on the southbridge's SMBus
/// ([`MemoryInit`](fstart_core::services::MemoryInit)).
#[cfg(feature = "bundle")]
pub(crate) fn train_from_spds<N, S>(
    northbridge: &mut N,
    southbridge: &mut S,
    boot_path: BootPath,
    cached: Option<&[u8]>,
    capture: &mut [u8],
) -> Result<Option<usize>, fstart_driver_intel::restart::Stop>
where
    N: for<'a> fstart_core::services::MemoryInit<
            Input<'a> = fstart_driver_intel::SpdTraining<'a>,
            Output = fstart_driver_intel::restart::Training,
        >,
    S: IntelSouthbridgeDriver,
{
    let smbus = southbridge
        .smbus_mut()
        .ok_or(fstart_core::services::ServiceError::NotInitialized)?;
    let training = northbridge.bring_up(fstart_driver_intel::SpdTraining {
        boot_path,
        smbus,
        cached,
        capture,
    })?;
    training.into()
}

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

#[cfg(feature = "bundle")]
pub trait IntelChipsetConfig: IntelPlatformConfig {
    type Northbridge: IntelNorthbridgeDriver;
    fn northbridge(&'static self)
    -> &'static <Self::Northbridge as IntelNorthbridgeDriver>::Config;
    fn southbridge(&'static self)
    -> &'static <Self::Southbridge as IntelSouthbridgeDriver>::Config;
}

#[cfg(feature = "bundle")]
pub trait IntelBoard: IntelBoardFacts<Platform: IntelStages> + 'static {}
#[cfg(feature = "bundle")]
impl<B> IntelBoard for B where B: IntelBoardFacts<Platform: IntelStages> + 'static {}

/// The chipset of board `B`.
#[cfg(feature = "bundle")]
pub(crate) type ChipsetOf<B> = <<B as IntelBoardFacts>::Platform as IntelStages>::Chipset;

pub const RAMSTAGE_NAME: &str = "ramstage";

/// Canonical role name (see `fstart_core::stage::POSTCAR_STAGE_NAME`):
/// all Intel CAR boards insert a stage with this name between bootblock and
/// ramstage. `fbuild` selects the postcar entry by it.
/// It names a stage *role*, not a board registry.
pub use fstart_core::stage::POSTCAR_STAGE_NAME;
