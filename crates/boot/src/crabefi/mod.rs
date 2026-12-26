//! Adapter layer between fstart drivers and CrabEFI platform traits.
//!
//! Bridges fstart's runtime services (`Console`, `Timer`, PCI config access) to the
//! trait objects that [`crabefi::PlatformConfig`] expects (`DebugOutput`,
//! `Timer`, `ResetHandler`).
//!
//! The adapter types are safe wrappers — no `unsafe` at the call site.

use core::{cell::Cell, fmt};

#[cfg(feature = "crabefi")]
pub mod capsule;
mod runtime;
pub mod settings;
#[cfg(all(feature = "tcg", feature = "crabefi"))]
mod tpm;
use runtime::{EMPTY_REGION, firmware_reservations, runtime_platform_config};

// Type aliases used by board-owned UEFI payload configuration.
pub type MemoryRegion = crabefi::MemoryRegion;
pub type MemoryType = crabefi::MemoryType;
pub type FramebufferConfig = crabefi::FramebufferConfig;
pub use crabefi::efi::dma::{DmaCoherency, DmaDomain};
pub use crabefi::fdt::PciDmaDomain;

/// Devices see memory at its CPU addresses and snoop the caches.
pub const COHERENT_IDENTITY_DMA: DmaDomain = DmaDomain {
    cpu_base: 0,
    device_base: 0,
    size: 1 << 48,
    coherency: DmaCoherency::Coherent,
};
pub use crabefi::{
    BlockDevice, BlockDeviceInfo, BlockError, BootPolicy, CapsuleBackend, EcamReadWidth,
    ExternalBoot, PciEcamRegion, RuntimeImageSource, RuntimePlatformConfig, RuntimeResetConfig,
    StorageBackend, UsbInit,
};
pub use crabefi::{peripheral, reset_mechanism};

/// Bridges an `fstart` [`fstart_core::services::BlockDevice`] to CrabEFI's
/// [`BlockDevice`] trait so platform-owned storage (such as sunxi MMC/SD) can
/// be exposed as an EFI block device.
pub struct BlockDeviceAdapter<'a> {
    inner: &'a dyn fstart_core::services::BlockDevice,
    name: &'a str,
    removable: bool,
    read_only: bool,
}

impl<'a> BlockDeviceAdapter<'a> {
    /// Wrap an `fstart` block device for CrabEFI.
    #[must_use]
    pub const fn new(
        inner: &'a dyn fstart_core::services::BlockDevice,
        name: &'a str,
        removable: bool,
        read_only: bool,
    ) -> Self {
        Self {
            inner,
            name,
            removable,
            read_only,
        }
    }
}

impl BlockDevice for BlockDeviceAdapter<'_> {
    fn info(&self) -> BlockDeviceInfo {
        let block_size = self.inner.block_size().max(512);
        let num_blocks = self.inner.size() / u64::from(block_size);
        BlockDeviceInfo {
            num_blocks,
            block_size,
            media_id: 0,
            removable: self.removable,
            read_only: self.read_only,
        }
    }

    fn read_blocks(&mut self, lba: u64, count: u32, buffer: &mut [u8]) -> Result<(), BlockError> {
        self.validate_io(lba, count, buffer)?;
        let block_size = u64::from(self.info().block_size);
        let offset = lba.checked_mul(block_size).ok_or(BlockError::OutOfRange)?;
        let len = usize::try_from(u64::from(count) * block_size)
            .map_err(|_| BlockError::InvalidParameter)?;
        let read = self
            .inner
            .read(offset, &mut buffer[..len])
            .map_err(|_| BlockError::DeviceError)?;
        if read < len {
            return Err(BlockError::DeviceError);
        }
        Ok(())
    }

    fn write_blocks(&mut self, lba: u64, count: u32, buffer: &[u8]) -> Result<(), BlockError> {
        if self.read_only {
            return Err(BlockError::WriteProtected);
        }
        self.validate_io(lba, count, buffer)?;
        let block_size = u64::from(self.info().block_size);
        let offset = lba.checked_mul(block_size).ok_or(BlockError::OutOfRange)?;
        let len = usize::try_from(u64::from(count) * block_size)
            .map_err(|_| BlockError::InvalidParameter)?;
        let written = self
            .inner
            .write(offset, &buffer[..len])
            .map_err(|e| match e {
                fstart_core::services::ServiceError::NotSupported => BlockError::WriteProtected,
                _ => BlockError::DeviceError,
            })?;
        if written < len {
            return Err(BlockError::DeviceError);
        }
        Ok(())
    }

    fn name(&self) -> &str {
        self.name
    }
}

/// fstart-owned UEFI payload configuration.
///
/// This keeps fstart stage code independent of CrabEFI internals and only
/// exposes the fields fstart boards currently support.
pub struct PlatformConfig<'a> {
    /// Physical memory map describing RAM, MMIO, and reserved regions.
    pub memory_map: &'a [MemoryRegion],
    /// Monotonic timer for `Stall()` and EFI timer events.
    pub timer: &'a dyn crabefi::Timer,
    /// System reset handler for EFI reset services.
    pub reset: &'a dyn crabefi::ResetHandler,
    /// Block devices to expose to EFI.
    pub block_devices: &'a mut [&'a mut dyn crabefi::BlockDevice],
    /// Optional bounded, boot-lifetime variable region. None is explicitly
    /// volatile; this adapter never discovers or unlocks whole-chip flash.
    pub variable_storage: Option<&'a mut dyn StorageBackend>,
    /// The firmware update writer, consumed before external execution.
    pub capsule_backend: Option<&'a mut dyn CapsuleBackend>,
    /// Debug/log output.
    pub debug_output: Option<&'a mut dyn crabefi::DebugOutput>,
    /// Console input.
    pub console_input: Option<&'a mut dyn crabefi::ConsoleInput>,
    /// Devices on fstart-owned buses, driven by CrabEFI.
    pub peripherals: alloc::vec::Vec<peripheral::Peripheral>,
    /// Framebuffer configuration for GOP.
    pub framebuffer: Option<FramebufferConfig>,
    /// ACPI RSDP physical address.
    pub acpi_rsdp: Option<u64>,
    /// SMBIOS entry point physical address.
    pub smbios: Option<u64>,
    /// Flattened Device Tree blob.
    pub fdt: Option<&'a [u8]>,
    /// Hardware random number generator.
    pub rng: Option<&'a dyn crabefi::Rng>,
    /// Actual PCI ECAM segment/bus bounds (empty enables ACPI/FDT discovery).
    pub ecam_regions: &'a [PciEcamRegion],
    /// Normalized separate runtime image and value-only platform mechanisms.
    pub runtime_image: RuntimeImageSource<'a>,
    pub runtime: RuntimePlatformConfig<'a>,
    /// Enabled fixed-address devices from the same facts used for ACPI.
    pub acpi_devices: &'a [fstart_core::acpi::AcpiGenericDevice],
    /// The firmware settings entry of CrabEFI's boot menu.
    pub hooks: Option<&'a dyn crabefi::PlatformHooks>,
    /// USB initialization and external-media boot policy.
    pub boot_policy: BootPolicy,
    /// How the devices of each PCI segment reach memory, where no device
    /// tree says so. CrabEFI drives no device of a segment without one.
    pub pci_dma_domains: alloc::vec::Vec<PciDmaDomain>,
}

/// Recommended warm-reset-preserved RAM window size for CrabEFI's deferred
/// runtime variable journal (matches CrabEFI's retained staging layout).
pub const DEFERRED_BUFFER_SIZE: u64 = 128 * 1024;

/// Devices, storage and policy a platform gives CrabEFI beyond the machine's
/// description. The default gives it none: volatile variables, the
/// architecture's reset and no settings menu.
#[derive(Default)]
pub struct UefiServices<'a> {
    /// Devices on fstart-owned buses, driven by CrabEFI.
    pub peripherals: alloc::vec::Vec<peripheral::Peripheral>,
    /// Bounded flash region for CrabEFI's variable store. None keeps the
    /// variables volatile.
    pub variable_storage: Option<&'a mut dyn StorageBackend>,
    /// A slot boot may offer an authenticated firmware update target.
    pub capsule_backend: Option<&'a mut dyn CapsuleBackend>,
    /// Optional warm-reset-preserved reserved RAM window for CrabEFI's
    /// deferred runtime variable journal. Honored only when
    /// `variable_storage` is also provided; `None` keeps deferred writes
    /// disabled.
    pub deferred_buffer: Option<fstart_core::description::Range>,
    /// Optional reset method callable after `ExitBootServices`; `None` uses
    /// the architecture default. Distinct from the boot-time ACPI controls.
    pub runtime_reset: Option<RuntimeResetConfig>,
    /// The options the firmware settings menu shows.
    pub settings: Option<settings::FirmwareSettings>,
    /// USB initialization and external-media boot policy.
    pub boot_policy: BootPolicy,
    /// How the devices of each PCI segment reach memory, on platforms
    /// without a device tree other than x86.
    pub pci_dma_domains: alloc::vec::Vec<PciDmaDomain>,
}

/// Common fstart-owned UEFI launch inputs.
pub struct UefiLaunchConfig<'a, 's> {
    /// What the platform lends CrabEFI beyond the machine's description.
    pub services: UefiServices<'s>,
    /// Boot-lifetime ACPI shutdown controls supplied by the platform.
    /// These do not extend the pinned separate runtime image's reset ABI.
    pub acpi_s5: &'a [fstart_core::description::AcpiSleepControl],
    /// Enabled fixed-address devices from the platform, without re-parsing AML.
    pub acpi_devices: &'a [fstart_core::acpi::AcpiGenericDevice],
    /// Console selected by board policy for UEFI debug/input adapters.
    pub console: Option<&'a dyn fstart_core::services::Console>,
    /// Platform-supplied block devices to expose to EFI (e.g. sunxi SD/MMC).
    pub block_devices: &'a mut [&'a mut dyn crabefi::BlockDevice],
    /// Framebuffer configuration for GOP.
    pub framebuffer: Option<FramebufferConfig>,
    /// ACPI RSDP physical address.
    pub acpi_rsdp: Option<u64>,
    /// Pre-reserved `FLOG` ACPI table (`base` = SDT address, `size` = reserved
    /// bytes including the 36-byte header) patched before OS handoff.
    pub acpi_log: Option<fstart_core::description::Range>,
    /// SMBIOS entry point physical address.
    pub smbios: Option<u64>,
    /// Flattened Device Tree blob.
    pub fdt: Option<&'a [u8]>,
    /// Actual PCI ECAM segment/bus bounds (empty enables ACPI/FDT discovery).
    pub ecam_regions: &'a [PciEcamRegion],
}

fn init_platform_raw(config: PlatformConfig<'_>) -> ! {
    enable_payload_cpu_features();
    // Fixed-address devices with a CrabEFI driver, such as AMD eMMC, are
    // bound by CrabEFI alongside the platform's other peripherals.
    let mut peripherals = config.peripherals;
    peripherals.extend(config.acpi_devices.iter().filter_map(|device| {
        let hid = device.hid.as_str();
        let (base, size) = device
            .resources
            .iter()
            .find_map(|resource| match resource {
                fstart_core::acpi::AcpiResource::Mmio { base, size } => Some((*base, *size)),
                _ => None,
            })?;
        peripheral::mmio_supported([hid]).then(|| {
            peripheral::Peripheral::Mmio(peripheral::MmioPeripheral {
                ids: alloc::vec![hid.into()],
                base,
                size,
            })
        })
    }));
    let mut platform = crabefi::PlatformConfig::new(
        config.memory_map,
        config.timer,
        config.reset,
        config.block_devices,
        config.runtime_image,
        config.runtime,
    );
    if let Some(storage) = config.variable_storage {
        platform.variable_storage = crabefi::VariableStorage::Platform(storage);
    }
    platform.firmware_info = config
        .capsule_backend
        .as_deref()
        .and_then(|b| b.firmware_info())
        .copied();
    platform.capsule_backend = config.capsule_backend;
    platform.debug_output = config.debug_output;
    platform.console_input = config.console_input;
    platform.peripherals = peripherals;
    platform.framebuffer = config.framebuffer;
    platform.acpi_rsdp = config.acpi_rsdp;
    platform.smbios = config.smbios;
    platform.fdt = config.fdt;
    if !config.pci_dma_domains.is_empty() {
        let mut info = crabefi::fdt::PlatformInfo::new();
        // More domains than CrabEFI holds panic here: a segment without its
        // domain would lose its devices silently.
        info.pci_dma_domains = config.pci_dma_domains.into_iter().collect();
        platform.acpi_info = Some(info);
    }
    platform.hooks = config.hooks;
    platform.rng = config.rng;
    platform.ecam_regions = config.ecam_regions;
    platform.boot_policy = config.boot_policy;
    #[cfg(all(feature = "tcg", feature = "crabefi"))]
    {
        platform.tpm_event_log = tpm::event_log_config();
    }
    crabefi::init_platform(platform)
}

/// Call `crabefi::init_platform()`. This is the entry point that never returns.
pub fn init_platform(config: PlatformConfig<'_>) -> ! {
    init_platform_raw(config)
}

/// Record the OpenSBI boot hart before CrabEFI installs its RISC-V EFI protocol.
#[cfg(target_arch = "riscv64")]
pub fn set_riscv_boot_hartid(hart_id: u64) {
    crabefi::efi::set_boot_hartid(hart_id);
}

/// Launch CrabEFI on x86 using fstart runtime state.
#[cfg(target_arch = "x86_64")]
pub fn launch_x86_uefi(
    launch: UefiLaunchConfig<'_, '_>,
    e820: &[E820Entry],
    platform_entries: &[MemoryRegion],
) -> ! {
    fstart_arch::x86::boot::disable_boot_media_rom_cache_for_handoff();
    let timer = TscTimer::new();
    let reset = X86Reset {
        controls: launch.acpi_s5,
    };
    let rng = X86Rng::new();
    let mut memory_map_buf: [MemoryRegion; 64] = [MemoryRegion {
        base: 0,
        size: 0,
        region_type: MemoryType::Reserved,
    }; 64];
    let mut reserved = [EMPTY_REGION; 16];
    let count = collect_firmware_reservations(platform_entries, &mut reserved);
    let memory_map_len =
        build_efi_memory_map_from_e820(e820, &reserved[..count], &mut memory_map_buf);
    let memory_map = &memory_map_buf[..memory_map_len];
    launch_with_adapters(launch, memory_map, &timer, &reset, Some(&rng))
}

/// Launch CrabEFI from a board-provided flat RAM/static memory description.
pub fn launch_flat_uefi(
    launch: UefiLaunchConfig<'_, '_>,
    static_entries: &[MemoryRegion],
    ram_base: u64,
    ram_size: u64,
    fdt_reservation: Option<(u64, u64)>,
) -> ! {
    #[cfg(not(target_arch = "riscv64"))]
    let timer = ArmGenericTimer::new();
    #[cfg(not(target_arch = "riscv64"))]
    let reset = PsciReset;
    let mut memory_map_buf: [MemoryRegion; 16] = [MemoryRegion {
        base: 0,
        size: 0,
        region_type: MemoryType::Reserved,
    }; 16];
    let memory_map_len = build_efi_memory_map(
        static_entries,
        ram_base,
        ram_size,
        fdt_reservation,
        &mut memory_map_buf,
    );
    let memory_map = &memory_map_buf[..memory_map_len];

    #[cfg(target_arch = "aarch64")]
    launch_with_adapters(launch, memory_map, &timer, &reset, None);

    #[cfg(target_arch = "riscv64")]
    {
        let timer = RiscvTimer;
        let reset = RiscvSbiReset;
        launch_with_adapters(launch, memory_map, &timer, &reset, None)
    }

    #[cfg(not(any(target_arch = "aarch64", target_arch = "riscv64")))]
    launch_with_adapters(launch, memory_map, &timer, &reset, None)
}

/// Launch CrabEFI at the current exception level from the RAM banks `ram`.
/// `platform_entries` are kept out of them, and MMIO is added to the map.
/// The stage's own image, heap and stack are reserved here.
#[cfg(target_arch = "aarch64")]
pub fn launch_aarch64_uefi(
    launch: UefiLaunchConfig<'_, '_>,
    ram: &[E820Entry],
    platform_entries: &[MemoryRegion],
) -> ! {
    let timer = ArmGenericTimer::new();
    let mut memory_map = [EMPTY_REGION; 64];
    let mut reserved = [EMPTY_REGION; 32];
    let count = collect_firmware_reservations(platform_entries, &mut reserved);
    let len = build_efi_memory_map_from_e820(ram, &reserved[..count], &mut memory_map);
    launch_with_adapters(launch, &memory_map[..len], &timer, &PsciReset, None)
}

/// Launch on x86 with an already reserved EFI memory map. CrabEFI finds its
/// devices through `launch.ecam_regions`, as on the boards whose map comes
/// from e820 ([`launch_x86_uefi`]); it only reads the BARs fstart assigned.
/// An empty region set disables PCI discovery, legacy fallback included.
#[cfg(target_arch = "x86_64")]
pub fn launch_x86_memory_map(launch: UefiLaunchConfig<'_, '_>, memory_map: &[MemoryRegion]) -> ! {
    let timer = TscTimer::new();
    let reset = X86Reset {
        controls: launch.acpi_s5,
    };
    let rng = X86Rng::new();
    crabefi::drivers::pci::set_ecam_regions(launch.ecam_regions).expect("PCI ECAM regions");
    fstart_arch::x86::boot::disable_boot_media_rom_cache_for_handoff();
    launch_with_adapters(launch, memory_map, &timer, &reset, Some(&rng))
}

fn launch_with_adapters(
    launch: UefiLaunchConfig<'_, '_>,
    memory_map: &[MemoryRegion],
    timer: &dyn crabefi::Timer,
    reset: &dyn crabefi::ResetHandler,
    rng: Option<&dyn crabefi::Rng>,
) -> ! {
    let mut debug_output = launch.console.map(ConsoleAdapter::new);
    if let Some(output) = debug_output.as_mut()
        && launch.services.variable_storage.is_none()
    {
        b"fstart: CrabEFI variables have no persistent backend or retained journal\r\n"
            .iter()
            .for_each(|byte| crabefi::DebugOutput::write_byte(output, *byte));
    }
    #[cfg(not(target_arch = "x86_64"))]
    if let Some(output) = debug_output.as_mut() {
        b"fstart: runtime wall-clock unsupported; no RTC runtime MMIO mapping\r\n"
            .iter()
            .for_each(|byte| crabefi::DebugOutput::write_byte(output, *byte));
    }
    // CrabEFI logs at fstart's level: the `debug_level` option the stage
    // resolved, within the build's. Its own level setting is then gone.
    crabefi::logger::set_platform_level(crabefi_level(
        fstart_log::BUILD_VERBOSITY,
        fstart_log::max_level(),
    ));
    let mut capsule_backend = launch.services.capsule_backend;
    let mut variable_storage = launch.services.variable_storage;
    let deferred_buffer = runtime::deferred_buffer_config(
        variable_storage.is_some(),
        launch.services.deferred_buffer,
    );
    let mut launch_settings = launch.services.settings;
    let has_settings = launch_settings.as_mut().is_some_and(settings::install);
    let platform_hooks = FstartHooks {
        settings: has_settings,
        #[cfg(feature = "acpi-log")]
        acpi_log: launch.acpi_log,
    };
    let hooks = (has_settings || (cfg!(feature = "acpi-log") && launch.acpi_log.is_some()))
        .then_some(&platform_hooks as &dyn crabefi::PlatformHooks);
    let mut block_devices: alloc::vec::Vec<&mut dyn crabefi::BlockDevice> = launch
        .block_devices
        .iter_mut()
        .map(|dev| &mut **dev as &mut dyn crabefi::BlockDevice)
        .collect();
    init_platform_raw(PlatformConfig {
        memory_map,
        timer,
        reset,
        block_devices: block_devices.as_mut_slice(),
        capsule_backend: capsule_backend
            .as_mut()
            .map(|b| &mut **b as &mut dyn CapsuleBackend),
        variable_storage: variable_storage
            .as_mut()
            .map(|storage| &mut **storage as &mut dyn StorageBackend),
        hooks,
        debug_output: debug_output
            .as_mut()
            .map(|d| d as &mut dyn crabefi::DebugOutput),
        // Serial input reaches CrabEFI through DebugOutput, which decodes
        // escape sequences; ConsoleInput is for real key sources.
        console_input: None,
        peripherals: launch.services.peripherals,
        framebuffer: launch.framebuffer,
        acpi_rsdp: launch.acpi_rsdp,
        smbios: launch.smbios,
        fdt: launch.fdt,
        rng,
        ecam_regions: launch.ecam_regions,
        // This constant follows the effective dependency features, including
        // full/basic unification. The loader checks ABI and exact capabilities.
        runtime_image: crabefi::BUNDLED_RUNTIME_IMAGE,
        runtime: runtime_platform_config(deferred_buffer, launch.services.runtime_reset),
        acpi_devices: launch.acpi_devices,
        boot_policy: launch.services.boot_policy,
        pci_dma_domains: launch.services.pci_dma_domains,
    })
}

/// Platform hooks bridging CrabEFI lifecycle transitions back to fstart:
/// the firmware-settings menu and finalization of the `FLOG` ACPI log table
/// right before OS handoff.
struct FstartHooks {
    settings: bool,
    #[cfg(feature = "acpi-log")]
    acpi_log: Option<fstart_core::description::Range>,
}

#[cfg(feature = "acpi-log")]
impl FstartHooks {
    fn patch_acpi_log(&self, snapshot: fstart_acpi::flog::Snapshot) {
        if let Some(log) = self.acpi_log {
            // SAFETY: platform reserved this identity-mapped FLOG ACPI table
            // inside the sealed ACPI store entry; no heap allocation occurs.
            unsafe {
                fstart_acpi::flog::refresh(log, snapshot);
            }
        }
    }
}

impl crabefi::PlatformHooks for FstartHooks {
    #[cfg(feature = "acpi-log")]
    fn quiesce_dma(&self) {
        // Covers CrabEFI's direct Linux boot as well as pre-ExitBootServices.
        self.patch_acpi_log(fstart_acpi::flog::Snapshot::Continue);
    }

    #[cfg(feature = "acpi-log")]
    fn on_exit_boot_services(&self) {
        self.patch_acpi_log(fstart_acpi::flog::Snapshot::Final);
    }

    fn firmware_settings_available(&self) -> bool {
        self.settings && settings::SettingsHooks.firmware_settings_available()
    }

    fn show_firmware_settings(&self) -> bool {
        self.settings && settings::SettingsHooks.show_firmware_settings()
    }
}

/// CrabEFI's level for fstart's `level` in a build of `verbosity`: never more
/// than the build prints itself.
fn crabefi_level(
    verbosity: Option<fstart_log::Verbosity>,
    level: fstart_log::Level,
) -> crabefi::logger::LevelFilter {
    use crabefi::logger::LevelFilter;
    use fstart_log::{Level, Verbosity};
    let level = match verbosity {
        Some(Verbosity::Off) => return LevelFilter::Off,
        Some(Verbosity::Max(build)) => level.min(build),
        None => level,
    };
    match level {
        Level::Error => LevelFilter::Error,
        Level::Warn => LevelFilter::Warn,
        Level::Info => LevelFilter::Info,
        Level::Debug => LevelFilter::Debug,
        Level::Trace => LevelFilter::Trace,
    }
}

#[cfg(test)]
#[test]
fn crabefi_logs_at_fstarts_level_within_the_build() {
    use crabefi::logger::LevelFilter;
    use fstart_log::{Level, Verbosity};
    assert_eq!(crabefi_level(None, Level::Trace), LevelFilter::Trace);
    assert_eq!(crabefi_level(None, Level::Warn), LevelFilter::Warn);
    let info = Some(Verbosity::Max(Level::Info));
    assert_eq!(crabefi_level(info, Level::Error), LevelFilter::Error);
    assert_eq!(crabefi_level(info, Level::Trace), LevelFilter::Info);
    assert_eq!(
        crabefi_level(Some(Verbosity::Off), Level::Error),
        LevelFilter::Off
    );
}

/// Enable architectural CPU features expected by common UEFI applications.
#[cfg(target_arch = "x86_64")]
fn enable_payload_cpu_features() {
    // GRUB's x86_64 EFI binary may use SSE instructions. Coreboot's CrabEFI
    // entry path enables SSE before entering Rust; fstart enters CrabEFI as a
    // library, so do the equivalent setup here before launching EFI payloads.
    unsafe {
        core::arch::asm!(
            "cld",
            "mov rax, cr0",
            "and rax, 0xfffffffffffffff3", // clear EM (bit 2) and TS (bit 3)
            "or  rax, 0x2",                // set MP (bit 1)
            "mov cr0, rax",
            "mov rax, cr4",
            "or  rax, 0x200",              // OSFXSR (bit 9)
            "or  rax, 0x400",              // OSXMMEXCPT (bit 10)
            "mov cr4, rax",
            out("rax") _,
            options(nostack, preserves_flags),
        );
    }
}

/// Non-x86 platforms currently need no additional CPU-feature setup here.
#[cfg(not(target_arch = "x86_64"))]
fn enable_payload_cpu_features() {}

// ---------------------------------------------------------------------------
// Console → DebugOutput adapter
// ---------------------------------------------------------------------------

/// Wraps an fstart [`Console`](fstart_core::services::Console) as a CrabEFI
/// [`DebugOutput`](crabefi::DebugOutput).
///
/// fstart's `Console` uses `&self` (MMIO is inherently interior-mutable)
/// and returns `Result`. CrabEFI's `DebugOutput` uses `&mut self` and
/// ignores errors. The adapter bridges both differences.
pub struct ConsoleAdapter<'a, C: fstart_core::services::Console + ?Sized> {
    console: &'a C,
    pending: Cell<Option<u8>>,
}

impl<'a, C: fstart_core::services::Console + ?Sized> ConsoleAdapter<'a, C> {
    /// Create a new adapter around an fstart console.
    pub const fn new(console: &'a C) -> Self {
        Self {
            console,
            pending: Cell::new(None),
        }
    }

    fn read_pending_or_console(&self) -> Option<u8> {
        self.pending
            .take()
            .or_else(|| self.console.read_byte().ok().flatten())
    }

    fn has_pending_or_console_input(&self) -> bool {
        if self.pending.get().is_some() {
            return true;
        }
        if let Some(byte) = self.console.read_byte().ok().flatten() {
            self.pending.set(Some(byte));
            true
        } else {
            false
        }
    }
}

impl<C: fstart_core::services::Console + ?Sized> crabefi::DebugOutput for ConsoleAdapter<'_, C> {
    fn write_byte(&mut self, byte: u8) {
        let _ = self.console.write_byte(byte);
        // EHCI and SPI are buffered; a complete CrabEFI log line must not
        // wait for an unrelated later message to fill the transmit buffer.
        if byte == b'\n' {
            let _ = self.console.flush();
        }
    }

    fn try_read_byte(&self) -> Option<u8> {
        self.read_pending_or_console()
    }

    fn has_input(&self) -> bool {
        self.has_pending_or_console_input()
    }
}

// `crabefi::DebugOutput` has `core::fmt::Write` as a supertrait,
// so this impl is required — not optional.
impl<C: fstart_core::services::Console + ?Sized> fmt::Write for ConsoleAdapter<'_, C> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            if byte == b'\n' {
                crabefi::DebugOutput::write_byte(self, b'\r');
            }
            crabefi::DebugOutput::write_byte(self, byte);
        }
        Ok(())
    }
}

// SAFETY: fstart's Console is Send + Sync (required by the trait bound).
// ConsoleAdapter holds an immutable reference to it, which is Send.
unsafe impl<C: fstart_core::services::Console + ?Sized> Send for ConsoleAdapter<'_, C> {}

// ---------------------------------------------------------------------------
// EFI memory map construction
// ---------------------------------------------------------------------------

/// Read the FDT total size from a raw pointer to an FDT blob.
///
/// Reads the `totalsize` field (big-endian `u32` at offset 4) from the
/// FDT header and rounds up to the next 4 KiB page boundary.
///
/// Returns 0 if `fdt_addr` is null (no FDT).
///
/// # Safety
///
/// `fdt_addr` must point to a valid FDT blob with at least 8 readable
/// bytes, or be null.
pub unsafe fn fdt_page_aligned_size(fdt_addr: u64) -> u64 {
    if fdt_addr == 0 {
        return 0;
    }
    let ptr = fdt_addr as *const u8;
    // SAFETY: caller guarantees valid FDT at this address.
    let total = unsafe { u32::from_be(core::ptr::read_unaligned(ptr.add(4) as *const u32)) } as u64;
    (total + 0xFFF) & !0xFFF // page-align up
}

/// Build the EFI map without exposing boot firmware or the FDT as allocatable
/// RAM. The separate runtime loader owns runtime-code/data reservations.
pub fn build_efi_memory_map(
    static_entries: &[MemoryRegion],
    ram_base: u64,
    ram_size: u64,
    fdt_reservation: Option<(u64, u64)>,
    buf: &mut [MemoryRegion],
) -> usize {
    let mut reserved = [EMPTY_REGION; 16];
    let mut count = collect_firmware_reservations(static_entries, &mut reserved);
    if let Some((base, size)) = fdt_reservation.filter(|(_, size)| *size > 0) {
        reserved[count] = MemoryRegion {
            base,
            size,
            region_type: MemoryType::Reserved,
        };
        count += 1;
    }
    let ram = E820Entry {
        addr: ram_base,
        size: ram_size,
        kind: 1,
    };
    build_efi_memory_map_from_e820(&[ram], &reserved[..count], buf)
}

// Re-export types used by the CrabEFI adapter.
pub use fstart_core::services::memory_detect::E820Entry;

fn collect_firmware_reservations(entries: &[MemoryRegion], buf: &mut [MemoryRegion]) -> usize {
    let firmware = firmware_reservations();
    let mut count = 0;
    for entry in entries
        .iter()
        .chain(&firmware)
        .filter(|entry| entry.size != 0)
    {
        let end = entry
            .base
            .checked_add(entry.size)
            .expect("memory region overflow");
        if buf[..count].iter().any(|previous| {
            previous.region_type == entry.region_type
                && previous.base <= entry.base
                && previous.base + previous.size >= end
        }) {
            continue;
        }
        buf[count] = *entry;
        count += 1;
    }
    count
}

// ---------------------------------------------------------------------------
// ARM Generic Timer → CrabEFI Timer adapter
// ---------------------------------------------------------------------------

/// CrabEFI [`Timer`](crabefi::Timer) backed by the ARM Generic Timer.
///
/// Reads `CNTPCT_EL0` for the tick count and `CNTFRQ_EL0` for the
/// frequency. Works on any AArch64 platform where the generic timer
/// is available (QEMU virt, SBSA, real hardware).
pub struct ArmGenericTimer {
    freq: u64,
}

impl Default for ArmGenericTimer {
    fn default() -> Self {
        Self::new()
    }
}

impl ArmGenericTimer {
    /// Create a new timer by reading `CNTFRQ_EL0`.
    pub fn new() -> Self {
        let freq: u64;
        #[cfg(target_arch = "aarch64")]
        unsafe {
            core::arch::asm!(
                "mrs {}, CNTFRQ_EL0",
                out(reg) freq,
                options(nomem, nostack, preserves_flags)
            );
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            freq = 1_000_000; // fallback for non-aarch64 (compile-only)
        }
        Self { freq }
    }
}

impl crabefi::Timer for ArmGenericTimer {
    fn current_ticks(&self) -> u64 {
        #[cfg(target_arch = "aarch64")]
        {
            let ticks: u64;
            unsafe {
                core::arch::asm!(
                    "mrs {}, CNTPCT_EL0",
                    out(reg) ticks,
                    options(nomem, nostack, preserves_flags)
                );
            }
            ticks
        }
        #[cfg(not(target_arch = "aarch64"))]
        0
    }

    fn ticks_per_second(&self) -> u64 {
        self.freq
    }
}

// ---------------------------------------------------------------------------
// PSCI Reset Handler
// ---------------------------------------------------------------------------

/// CrabEFI [`ResetHandler`](crabefi::ResetHandler) using ARM PSCI calls.
///
/// Calls PSCI SYSTEM_RESET (warm/cold) or SYSTEM_OFF (shutdown) with an SMC:
/// TF-A runs at EL3 before CrabEFI starts, and no hypervisor takes an HVC.
pub struct PsciReset;

impl crabefi::ResetHandler for PsciReset {
    fn reset(&self, reset_type: crabefi::ResetType) -> ! {
        #[cfg(target_arch = "aarch64")]
        {
            let function_id: u32 = match reset_type {
                crabefi::ResetType::Cold | crabefi::ResetType::Warm => 0x8400_0009, // SYSTEM_RESET
                crabefi::ResetType::Shutdown => 0x8400_0008,                        // SYSTEM_OFF
                // ResetType is #[non_exhaustive]; default unknown variants to cold reset.
                _ => 0x8400_0009,
            };
            // SAFETY: PSCI does not return from these calls.
            unsafe {
                core::arch::asm!(
                    "smc #0",
                    "2: wfe",
                    "b 2b",
                    in("x0") function_id as u64,
                    options(noreturn)
                );
            }
        }

        #[cfg(not(target_arch = "aarch64"))]
        {
            let _ = reset_type;
            loop {
                core::hint::spin_loop();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// RISC-V time/SBI reset adapters
// ---------------------------------------------------------------------------

/// CrabEFI [`Timer`](crabefi::Timer) backed by QEMU virt's 10 MHz `time` CSR.
#[cfg(target_arch = "riscv64")]
pub struct RiscvTimer;

#[cfg(target_arch = "riscv64")]
impl crabefi::Timer for RiscvTimer {
    fn current_ticks(&self) -> u64 {
        let ticks: u64;
        // SAFETY: `rdtime` reads the supervisor-visible monotonic counter.
        unsafe {
            core::arch::asm!(
                "rdtime {}",
                out(reg) ticks,
                options(nomem, nostack, preserves_flags),
            );
        }
        ticks
    }

    fn ticks_per_second(&self) -> u64 {
        10_000_000
    }
}

/// CrabEFI [`ResetHandler`](crabefi::ResetHandler) using OpenSBI SRST.
#[cfg(target_arch = "riscv64")]
pub struct RiscvSbiReset;

#[cfg(target_arch = "riscv64")]
impl crabefi::ResetHandler for RiscvSbiReset {
    fn reset(&self, reset_type: crabefi::ResetType) -> ! {
        let reset_type = match reset_type {
            crabefi::ResetType::Shutdown => 0,
            crabefi::ResetType::Cold => 1,
            crabefi::ResetType::Warm => 2,
            _ => 1,
        };
        fstart_arch::riscv64::sbi_system_reset(reset_type)
    }
}

// ---------------------------------------------------------------------------
// x86_64 TSC Timer → CrabEFI Timer adapter
// ---------------------------------------------------------------------------

/// CrabEFI [`Timer`](crabefi::Timer) backed by the x86 TSC.
///
/// Obtains the TSC frequency from [`fstart_arch::x86::tsc_frequency_hz()`]
/// and uses that value for TSC-to-time conversion.
#[cfg(target_arch = "x86_64")]
pub struct TscTimer {
    tsc_freq: u64,
}

#[cfg(target_arch = "x86_64")]
impl Default for TscTimer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(target_arch = "x86_64")]
impl TscTimer {
    /// Create a new timer from the platform TSC frequency hint.
    pub fn new() -> Self {
        Self {
            tsc_freq: fstart_arch::x86::tsc_frequency_hz(),
        }
    }

    /// Read the Time Stamp Counter.
    #[inline]
    fn rdtsc() -> u64 {
        let lo: u32;
        let hi: u32;
        unsafe {
            core::arch::asm!(
                "rdtsc",
                out("eax") lo,
                out("edx") hi,
                options(nomem, nostack, preserves_flags)
            );
        }
        ((hi as u64) << 32) | (lo as u64)
    }
}

#[cfg(target_arch = "x86_64")]
impl crabefi::Timer for TscTimer {
    fn current_ticks(&self) -> u64 {
        Self::rdtsc()
    }

    fn ticks_per_second(&self) -> u64 {
        self.tsc_freq
    }
}

// ---------------------------------------------------------------------------
// x86 platform reset mechanisms → CrabEFI ResetHandler
// ---------------------------------------------------------------------------

/// Boot-lifetime reset adapter: platform-owned ACPI shutdown controls and
/// the shared x86 CF9 reboot mechanism (also advertised by runtime and FADT).
#[cfg(target_arch = "x86_64")]
pub struct X86Reset<'a> {
    controls: &'a [fstart_core::description::AcpiSleepControl],
}

#[cfg(target_arch = "x86_64")]
impl crabefi::ResetHandler for X86Reset<'_> {
    fn reset(&self, reset_type: crabefi::ResetType) -> ! {
        match reset_type {
            crabefi::ResetType::Shutdown => {
                fstart_arch::x86::legacy_pc::enter_acpi_s5(self.controls);
            }
            _ => fstart_arch::x86::boot::system_reset(true),
        }
    }
}

// ---------------------------------------------------------------------------
// x86 RDRAND → CrabEFI Rng adapter
// ---------------------------------------------------------------------------

/// CrabEFI [`Rng`](crabefi::Rng) backed by the x86 RDRAND instruction.
///
/// Falls back to a simple LFSR if RDRAND is not available (very old CPUs).
#[cfg(target_arch = "x86_64")]
pub struct X86Rng {
    has_rdrand: bool,
}

#[cfg(target_arch = "x86_64")]
impl Default for X86Rng {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(target_arch = "x86_64")]
impl X86Rng {
    /// Check CPUID for RDRAND support (ECX bit 30 of leaf 1).
    pub fn new() -> Self {
        let (_, _, ecx, _) = fstart_arch::x86::cpuid(1);
        Self {
            has_rdrand: ecx & (1 << 30) != 0,
        }
    }

    /// Read a 64-bit random value via RDRAND with retry.
    fn rdrand64() -> Option<u64> {
        let mut val: u64;
        let mut ok: u8;
        for _ in 0..10 {
            unsafe {
                core::arch::asm!(
                    "rdrand {val}",
                    "setc {ok}",
                    val = out(reg) val,
                    ok = out(reg_byte) ok,
                    options(nomem, nostack),
                );
            }
            if ok != 0 && val != !0u64 {
                return Some(val);
            }
        }
        None
    }
}

#[cfg(target_arch = "x86_64")]
impl crabefi::Rng for X86Rng {
    fn get_random(&self, buffer: &mut [u8]) -> Result<(), crabefi::RngError> {
        if !self.has_rdrand {
            return Err(crabefi::RngError::Unsupported);
        }
        let mut offset = 0;
        while offset < buffer.len() {
            let val = Self::rdrand64().ok_or(crabefi::RngError::HardwareError)?;
            let bytes = val.to_le_bytes();
            let remaining = buffer.len() - offset;
            let copy_len = remaining.min(8);
            buffer[offset..offset + copy_len].copy_from_slice(&bytes[..copy_len]);
            offset += copy_len;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// e820 → EFI memory map conversion (x86_64)
// ---------------------------------------------------------------------------

/// Build an EFI memory map from e820 entries, carving out firmware regions.
///
/// Converts e820 type codes and carves platform/boot-firmware reservations
/// out of RAM. Only CrabEFI's separate loader allocates runtime code/data.
///
/// Returns the number of entries written to `buf`.
///
/// # Arguments
///
/// - `e820`: slice of e820 entries from MemoryDetect
/// - `rom_entries`: platform and firmware reservations
/// - `buf`: output buffer for EFI memory regions
///
/// Panics if a range overflows or bounded buffers cannot represent the map;
/// never drops a reservation.
pub fn build_efi_memory_map_from_e820(
    e820: &[E820Entry],
    rom_entries: &[MemoryRegion],
    buf: &mut [MemoryRegion],
) -> usize {
    let mut idx = 0;

    // 1. Static entries outside RAM (flash, MMIO apertures, etc.).  Static
    // entries that overlap RAM are emitted while splitting the RAM e820 range
    // below; copying them here would create overlapping EFI descriptors.
    for entry in rom_entries {
        let entry_end = entry.base.saturating_add(entry.size);
        let overlaps_ram = e820.iter().any(|e| {
            e.kind == 1 && entry.base < e.addr.saturating_add(e.size) && entry_end > e.addr
        });
        let overlaps_non_ram = e820.iter().any(|e| {
            e.kind != 1 && entry.base < e.addr.saturating_add(e.size) && entry_end > e.addr
        });
        if overlaps_ram || overlaps_non_ram {
            continue;
        }
        buf[idx] = *entry;
        idx += 1;
    }

    // 2. Convert e820 entries, splitting RAM that overlaps firmware or
    // platform table allocations (ACPI/SMBIOS) supplied as static entries.
    for e in e820 {
        let r_start = e.addr;
        let r_end = e
            .addr
            .checked_add(e.size)
            .expect("E820 region address overflow");
        let region_type = match e.kind {
            1 => MemoryType::Ram,
            2 => MemoryType::Reserved,
            3 => MemoryType::AcpiReclaimable,
            4 => MemoryType::AcpiNvs,
            _ => MemoryType::Reserved,
        };

        if region_type != MemoryType::Ram {
            // Non-RAM: pass through as-is.
            buf[idx] = MemoryRegion {
                base: e.addr,
                size: e.size,
                region_type,
            };
            idx += 1;
            continue;
        }

        let mut holes: [(u64, u64, MemoryType); 16] = [(0, 0, MemoryType::Reserved); 16];
        let mut n_holes = 0;

        for entry in rom_entries {
            let h_start = entry.base.max(r_start);
            let h_end = entry.base.saturating_add(entry.size).min(r_end);
            if h_start < h_end {
                holes[n_holes] = (h_start, h_end, entry.region_type);
                n_holes += 1;
            }
        }

        for i in 1..n_holes {
            let mut j = i;
            while j > 0 && holes[j - 1].0 > holes[j].0 {
                holes.swap(j - 1, j);
                j -= 1;
            }
        }

        let mut cursor = r_start;
        for &(h_start, h_end, h_type) in holes.iter().take(n_holes) {
            if cursor < h_start {
                buf[idx] = MemoryRegion {
                    base: cursor,
                    size: h_start - cursor,
                    region_type: MemoryType::Ram,
                };
                idx += 1;
            }

            if h_end > cursor {
                let start = h_start.max(cursor);
                buf[idx] = MemoryRegion {
                    base: start,
                    size: h_end - start,
                    region_type: h_type,
                };
                idx += 1;
                cursor = h_end;
            }
        }

        if cursor < r_end {
            buf[idx] = MemoryRegion {
                base: cursor,
                size: r_end - cursor,
                region_type: MemoryType::Ram,
            };
            idx += 1;
        }
    }

    idx
}

#[cfg(test)]
mod memory_map_tests {
    use super::*;
    use fstart_core::services::memory_detect::E820Kind;

    #[test]
    #[should_panic(expected = "E820 region address overflow")]
    fn overflowing_e820_range_is_rejected() {
        let entry = E820Entry::new(u64::MAX - 0xfff, 0x2000, E820Kind::Ram);
        let mut output = [EMPTY_REGION; 4];
        build_efi_memory_map_from_e820(&[entry], &[], &mut output);
    }

    #[test]
    #[should_panic(expected = "E820 region address overflow")]
    fn overflowing_non_ram_e820_range_is_rejected() {
        let entry = E820Entry::new(u64::MAX - 0xfff, 0x2000, E820Kind::Reserved);
        let mut output = [EMPTY_REGION; 4];
        build_efi_memory_map_from_e820(&[entry], &[], &mut output);
    }
}
