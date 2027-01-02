//! Adapter layer between fstart drivers and CrabEFI platform traits.

use core::{cell::Cell, fmt};

#[cfg(feature = "crabefi")]
pub mod capsule;
mod runtime;
pub mod settings;
#[cfg(all(feature = "tcg", feature = "crabefi"))]
mod tpm;
use runtime::runtime_platform_config;

#[cfg(target_arch = "x86_64")]
use crate::machine::TscTimer;
pub use crate::machine::{
    EcamReadWidth, FramebufferConfig, MemoryRegion, MemoryType, PciEcamRegion,
};
use crate::machine::{e820_type, live_ranges, log_level, region};
pub use crabefi::efi::dma::{DmaCoherency, DmaDomain};
pub use crabefi::fdt::PciDmaDomain;
pub use crabefi::{
    BlockDevice, BlockDeviceInfo, BlockError, BootPolicy, CapsuleBackend, ExternalBoot,
    RuntimeImageSource, RuntimePlatformConfig, RuntimeResetConfig, StorageBackend, UsbInit,
};
pub use crabefi::{peripheral, reset_mechanism};
use fstart_core::description::Range;

/// Devices see memory at its CPU addresses and snoop the caches.
pub const COHERENT_IDENTITY_DMA: DmaDomain = DmaDomain {
    cpu_base: 0,
    device_base: 0,
    size: 1 << 48,
    coherency: DmaCoherency::Coherent,
};

pub struct BlockDeviceAdapter<'a> {
    inner: &'a dyn fstart_core::services::BlockDevice,
    name: &'a str,
    removable: bool,
    read_only: bool,
}

impl<'a> BlockDeviceAdapter<'a> {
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

/// Retained RAM window size for CrabEFI's deferred runtime variable journal.
pub const DEFERRED_BUFFER_SIZE: u64 = 128 * 1024;

#[derive(Default)]
pub struct UefiServices<'a> {
    pub peripherals: alloc::vec::Vec<peripheral::Peripheral>,
    pub block_devices: alloc::vec::Vec<&'a mut dyn BlockDevice>,
    /// `None` keeps variables volatile.
    pub variable_storage: Option<&'a mut dyn StorageBackend>,
    pub capsule_backend: Option<&'a mut dyn CapsuleBackend>,
    /// Warm-reset-preserved RAM window for deferred runtime variable writes;
    /// honored only when `variable_storage` is also provided.
    pub deferred_buffer: Option<fstart_core::description::Range>,
    /// Reset method callable after `ExitBootServices`; `None` uses arch default.
    pub runtime_reset: Option<RuntimeResetConfig>,
    pub settings: Option<settings::FirmwareSettings>,
    pub boot_policy: BootPolicy,
    pub pci_dma_domains: alloc::vec::Vec<PciDmaDomain>,
}

pub struct UefiLaunchConfig<'a, 's> {
    pub services: UefiServices<'s>,
    pub acpi_s5: &'a [fstart_core::description::AcpiSleepControl],
    pub acpi_devices: &'a [fstart_core::acpi::AcpiGenericDevice],
    pub console: Option<&'a dyn fstart_core::services::Console>,
    pub framebuffer: Option<fstart_core::services::FramebufferInfo>,
    pub acpi_rsdp: Option<u64>,
    /// Pre-reserved `FLOG` ACPI table (`base` = SDT address, `size` = reserved
    /// bytes including the 36-byte header) patched before OS handoff.
    pub acpi_log: Option<fstart_core::description::Range>,
    pub smbios: Option<u64>,
    pub fdt: Option<&'a [u8]>,
    /// Empty enables ACPI/FDT discovery.
    pub ecam_regions: &'a [PciEcamRegion],
}

#[cfg(target_arch = "riscv64")]
pub fn set_riscv_boot_hartid(hart_id: u64) {
    crabefi::efi::set_boot_hartid(hart_id);
}

#[cfg(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    target_arch = "riscv64"
))]
pub fn launch_uefi(
    launch: UefiLaunchConfig<'_, '_>,
    e820: &[E820Entry],
    platform_entries: &[MemoryRegion],
) -> ! {
    let reserved = collect_firmware_reservations(platform_entries);
    let memory_map = build_efi_memory_map_from_e820(e820, &reserved);

    cfg_select! {
        target_arch = "x86_64" => {
            fstart_arch::x86::boot::disable_boot_media_rom_cache_for_handoff();
            let timer = TscTimer::new();
            let reset = X86Reset {
                controls: launch.acpi_s5,
            };
            let rng = X86Rng::new();
            launch_with_adapters(launch, &memory_map, &timer, &reset, Some(&rng))
        }
        target_arch = "aarch64" => {
            let timer = ArmGenericTimer::new();
            launch_with_adapters(launch, &memory_map, &timer, &PsciReset, None)
        }
        target_arch = "riscv64" => {
            launch_with_adapters(launch, &memory_map, &RiscvTimer, &RiscvSbiReset, None)
        }
    }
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
    // CrabEFI logs at fstart's level; its own level setting is then gone.
    crabefi::logger::set_platform_level(log_level());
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
    let mut block_devices_src = launch.services.block_devices;
    let mut block_devices: alloc::vec::Vec<&mut dyn crabefi::BlockDevice> = block_devices_src
        .iter_mut()
        .map(|dev| &mut **dev as &mut dyn crabefi::BlockDevice)
        .collect();

    enable_payload_cpu_features();
    // Fixed-address devices with a CrabEFI driver, such as AMD eMMC, are
    // bound by CrabEFI alongside the platform's other peripherals.
    let mut peripherals = launch.services.peripherals;
    peripherals.extend(launch.acpi_devices.iter().filter_map(|device| {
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
        memory_map,
        timer,
        reset,
        block_devices.as_mut_slice(),
        // This constant follows the effective dependency features, including
        // full/basic unification. The loader checks ABI and exact capabilities.
        crabefi::BUNDLED_RUNTIME_IMAGE,
        runtime_platform_config(deferred_buffer, launch.services.runtime_reset),
    );
    if let Some(storage) = variable_storage.as_mut() {
        platform.variable_storage = crabefi::VariableStorage::Platform(&mut **storage);
    }
    platform.firmware_info = capsule_backend
        .as_deref()
        .and_then(|b| b.firmware_info())
        .copied();
    // A volatile OsIndications request cannot survive the reset. In that case
    // CrabEFI can consume a newer signed release from a writable ESP instead.
    if platform.firmware_info.is_some() && launch.services.deferred_buffer.is_none() {
        platform.capsule_file_trigger = crabefi::CapsuleFileTrigger::FilePresent;
    }
    platform.capsule_backend = capsule_backend
        .as_mut()
        .map(|b| &mut **b as &mut dyn CapsuleBackend);
    platform.debug_output = debug_output
        .as_mut()
        .map(|d| d as &mut dyn crabefi::DebugOutput);
    // Serial input reaches CrabEFI through DebugOutput, which decodes
    // escape sequences; ConsoleInput is for real key sources.
    platform.console_input = None;
    platform.peripherals = peripherals;
    platform.framebuffer = launch.framebuffer.map(crate::machine::framebuffer);
    platform.acpi_rsdp = launch.acpi_rsdp;
    platform.smbios = launch.smbios;
    platform.fdt = launch.fdt;
    if !launch.services.pci_dma_domains.is_empty() {
        let mut info = crabefi::fdt::PlatformInfo::new();
        // More domains than CrabEFI holds panic here: a segment without its
        // domain would lose its devices silently.
        info.pci_dma_domains = launch.services.pci_dma_domains.into_iter().collect();
        platform.acpi_info = Some(info);
    }
    platform.hooks = hooks;
    platform.rng = rng;
    platform.ecam_regions = launch.ecam_regions;
    platform.boot_policy = launch.services.boot_policy;
    #[cfg(all(feature = "tcg", feature = "crabefi"))]
    {
        platform.tpm_event_log = tpm::event_log_config();
    }
    crabefi::init_platform(platform)
}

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

#[cfg(target_arch = "x86_64")]
fn enable_payload_cpu_features() {
    // Enable SSE before launching EFI payloads (e.g. GRUB x86_64).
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

#[cfg(not(target_arch = "x86_64"))]
fn enable_payload_cpu_features() {}

pub struct ConsoleAdapter<'a, C: fstart_core::services::Console + ?Sized> {
    console: &'a C,
    pending: Cell<Option<u8>>,
}

impl<'a, C: fstart_core::services::Console + ?Sized> ConsoleAdapter<'a, C> {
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

pub use fstart_core::services::memory_detect::E820Entry;

fn collect_firmware_reservations(entries: &[MemoryRegion]) -> alloc::vec::Vec<MemoryRegion> {
    // The stage's live memory is boot firmware, not runtime code or data:
    // CrabEFI allocates and describes the separate runtime image itself.
    let firmware = live_ranges().map(|range| region(range, MemoryType::Reserved));
    let mut buf = alloc::vec::Vec::with_capacity(entries.len() + firmware.len());
    for entry in entries
        .iter()
        .chain(&firmware)
        .filter(|entry| entry.size != 0)
    {
        let end = entry
            .base
            .checked_add(entry.size)
            .expect("memory region overflow");
        if buf.iter().any(|previous: &MemoryRegion| {
            previous.region_type == entry.region_type
                && previous.base <= entry.base
                && previous.base + previous.size >= end
        }) {
            continue;
        }
        buf.push(*entry);
    }
    buf
}

pub struct ArmGenericTimer {
    freq: u64,
}

impl Default for ArmGenericTimer {
    fn default() -> Self {
        Self::new()
    }
}

impl ArmGenericTimer {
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

/// Calls PSCI SYSTEM_RESET or SYSTEM_OFF via SMC (TF-A at EL3).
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
    pub fn new() -> Self {
        // CPUID.01H:ECX[30] = RDRAND
        let (_, _, ecx, _) = fstart_arch::x86::cpuid(1);
        Self {
            has_rdrand: ecx & (1 << 30) != 0,
        }
    }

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

pub fn build_efi_memory_map_from_e820(
    e820: &[E820Entry],
    rom_entries: &[MemoryRegion],
) -> alloc::vec::Vec<MemoryRegion> {
    let mut out = alloc::vec::Vec::with_capacity(e820.len() + rom_entries.len() * 2);

    // Static entries overlapping e820 ranges are emitted while splitting RAM
    // below; copying them here would create overlapping EFI descriptors.
    for entry in rom_entries {
        let entry_end = entry.base.saturating_add(entry.size);
        let overlaps_e820 = e820
            .iter()
            .any(|e| entry.base < e.addr.saturating_add(e.size) && entry_end > e.addr);
        if overlaps_e820 {
            continue;
        }
        out.push(*entry);
    }

    let mut holes = alloc::vec::Vec::with_capacity(rom_entries.len());
    for e in e820 {
        let r_start = e.addr;
        let r_end = e
            .addr
            .checked_add(e.size)
            .expect("E820 region address overflow");
        let region_type = e820_type(e.kind);

        if region_type != MemoryType::Ram {
            out.push(region(Range::new(e.addr, e.size), region_type));
            continue;
        }

        holes.clear();
        for entry in rom_entries {
            let h_start = entry.base.max(r_start);
            let h_end = entry.base.saturating_add(entry.size).min(r_end);
            if h_start < h_end {
                holes.push((h_start, h_end, entry.region_type));
            }
        }
        holes.sort_by_key(|&(start, _, _)| start);

        let mut cursor = r_start;
        for &(h_start, h_end, h_type) in &holes {
            if cursor < h_start {
                out.push(region(
                    Range::new(cursor, h_start - cursor),
                    MemoryType::Ram,
                ));
            }
            if h_end > cursor {
                let start = h_start.max(cursor);
                out.push(region(Range::new(start, h_end - start), h_type));
                cursor = h_end;
            }
        }

        if cursor < r_end {
            out.push(region(Range::new(cursor, r_end - cursor), MemoryType::Ram));
        }
    }

    out
}

#[cfg(test)]
mod memory_map_tests {
    use super::*;
    use fstart_core::services::memory_detect::E820Kind;

    #[test]
    #[should_panic(expected = "E820 region address overflow")]
    fn overflowing_e820_range_is_rejected() {
        let entry = E820Entry::new(u64::MAX - 0xfff, 0x2000, E820Kind::Ram);
        let _ = build_efi_memory_map_from_e820(&[entry], &[]);
    }

    #[test]
    #[should_panic(expected = "E820 region address overflow")]
    fn overflowing_non_ram_e820_range_is_rejected() {
        let entry = E820Entry::new(u64::MAX - 0xfff, 0x2000, E820Kind::Reserved);
        let _ = build_efi_memory_map_from_e820(&[entry], &[]);
    }
}
