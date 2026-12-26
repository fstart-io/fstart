//! Adapter between fstart and crabios, the legacy PC BIOS linked into an x86
//! stage. Its real-mode services stay resident in the stage's memory, which
//! the memory map it serves reports as reserved.

use core::num::NonZeroU8;

use crabios_core::{
    BiosMemoryRegion, BootMenu, Config, Console, FramebufferConfig, MemoryType, MmioInitPolicy,
    PciEcamRegion, PhysRange, Platform, ResetHandler, SerialConfig, TimeSource, Timer,
};
use fstart_core::description::{Description, Range};
use fstart_core::services::memory_detect::{E820Entry, E820Kind, MAX_E820_ENTRIES};
use fstart_log::DebugValue;

const BOOT_MENU: BootMenu = BootMenu::Countdown {
    seconds: NonZeroU8::new(3).unwrap(),
};

/// crabios logs through the `log` crate; print its records as fstart's own.
struct FstartLog;

impl log::Log for FstartLog {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        // `log::max_level` is fstart's runtime level (see `launch`), and the
        // macros below apply the build's.
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        let message = DebugValue(record.args());
        match record.level() {
            log::Level::Error => fstart_log::error!("crabios: {:?}", message),
            log::Level::Warn => fstart_log::warn!("crabios: {:?}", message),
            log::Level::Info => fstart_log::info!("crabios: {:?}", message),
            log::Level::Debug => fstart_log::debug!("crabios: {:?}", message),
            log::Level::Trace => fstart_log::trace!("crabios: {:?}", message),
        }
    }

    fn flush(&self) {
        fstart_log::flush();
    }
}

struct Tsc;

impl Timer for Tsc {
    fn current_ticks(&self) -> u64 {
        fstart_arch::x86::rdtsc()
    }

    fn ticks_per_second(&self) -> u64 {
        fstart_arch::x86::tsc_frequency_hz()
    }
}

struct Cf9Reset;

impl ResetHandler for Cf9Reset {
    fn reset(&self) -> ! {
        fstart_arch::x86::boot::system_reset(true)
    }
}

fn region(entry: &E820Entry) -> BiosMemoryRegion {
    const RAM: u32 = E820Kind::Ram as u32;
    const ACPI: u32 = E820Kind::Acpi as u32;
    const NVS: u32 = E820Kind::Nvs as u32;
    BiosMemoryRegion {
        base: entry.addr,
        size: entry.size,
        region_type: match entry.kind {
            RAM => MemoryType::Ram,
            ACPI => MemoryType::AcpiReclaimable,
            NVS => MemoryType::AcpiNvs,
            _ => MemoryType::Reserved,
        },
    }
}

/// Install the BIOS services and boot a disk.
///
/// # Safety
/// The caller is the boot CPU in an x86 stage that identity maps the low
/// 4 GiB, and `description` is accurate. Nothing else of the firmware uses
/// the first MiB any more, and `0xf0000..0x100000` decodes to writable RAM or
/// belongs to a Q35 or i440FX host bridge, whose PAM crabios opens itself.
///
/// The BIOS services run in this stage's context for as long as the booted
/// software calls them: its heap, the console it logs to and, in long mode,
/// the page tables in CR3 (below 4 GiB) stay valid and reserved.
pub unsafe fn launch(description: &Description<'_>) -> ! {
    static LOG: FstartLog = FstartLog;
    if log::set_logger(&LOG).is_ok() {
        log::set_max_level(match fstart_log::max_level() {
            fstart_log::Level::Error => log::LevelFilter::Error,
            fstart_log::Level::Warn => log::LevelFilter::Warn,
            fstart_log::Level::Info => log::LevelFilter::Info,
            fstart_log::Level::Debug => log::LevelFilter::Debug,
            fstart_log::Level::Trace => log::LevelFilter::Trace,
        });
    }

    let owned = |range: Range, region_type| BiosMemoryRegion {
        base: range.base,
        size: range.size,
        region_type,
    };
    let memory: heapless::Vec<_, { MAX_E820_ENTRIES + 2 }> = (description.memory.iter())
        .map(region)
        .chain([owned(description.firmware, MemoryType::Reserved)])
        .chain((description.acpi).map(|acpi| owned(acpi.region, MemoryType::AcpiNvs)))
        .collect();
    let live: heapless::Vec<_, 5> = crate::live_ranges::current()
        .iter()
        .filter_map(|range| PhysRange::new(range.base, range.base + range.size))
        .collect();
    let ecam = description.pci_root.map(|root| PciEcamRegion {
        base: root.ecam_base,
        segment: root.segment,
        bus_start: root.bus_start,
        bus_end: root.bus_end,
    });
    let framebuffer = description.framebuffer.map(|info| FramebufferConfig {
        physical_address: info.base_addr,
        width: info.width,
        height: info.height,
        stride: info.stride,
        bits_per_pixel: info.bits_per_pixel,
        red_mask_pos: info.red_pos,
        red_mask_size: info.red_size,
        green_mask_pos: info.green_pos,
        green_mask_size: info.green_size,
        blue_mask_pos: info.blue_pos,
        blue_mask_size: info.blue_size,
    });
    // crabios resets the UART's FIFOs.
    fstart_log::flush();
    // Without a UART only the log keeps fstart's console.
    let console = description.uart.map_or(Console::None, |port| {
        Console::Uart(SerialConfig {
            mmio: !port.io_port,
            baseaddr: port.base,
            baud: port.baud,
            regwidth: port.reg_stride,
            input_hertz: port.clock_hz,
            // fstart's console driver has set it up already.
            mmio_init_policy: MmioInitPolicy::Inherit,
        })
    });

    let bios = Platform::new(&memory, &live)
        .console(console)
        .unwrap_or_else(|error| fail("console", &error))
        .plan(Config {
            time: TimeSource::Platform(&Tsc),
            framebuffer,
            pci_ecam_regions: ecam.as_slice(),
            block_devices: &mut [],
            legacy_region: None,
            reset: &Cf9Reset,
            boot_menu: BOOT_MENU,
            acpi_rsdp: description.acpi.map(|acpi| acpi.rsdp),
            smbios_entry: description.smbios,
            #[cfg(target_arch = "x86_64")]
            pml4_phys: fstart_arch::x86::boot::paging::read_cr3() & !0xfff,
        })
        .unwrap_or_else(|error| fail("plan", &error))
        .install()
        .unwrap_or_else(|error| fail("install", &error));
    bios.boot()
}

fn fail(stage: &str, error: &dyn core::fmt::Debug) -> ! {
    fstart_log::error!("crabios: {} failed: {:?}", stage, DebugValue(error));
    fstart_arch::x86::boot::halt()
}
