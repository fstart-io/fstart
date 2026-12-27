//! Adapter between fstart and crabios, the legacy PC BIOS linked into an x86
//! stage. Its real-mode services stay resident in the stage's memory, which
//! the memory map it serves reports as reserved.

use core::num::NonZeroU8;

use crabios_core::{
    BootMenu, Config, Console, MmioInitPolicy, PhysRange, Platform, ResetHandler, SerialConfig,
    TimeSource,
};
use fstart_core::description::{Description, Range};
use fstart_core::services::memory_detect::MAX_E820_ENTRIES;
use fstart_log::DebugValue;

use crate::machine::{self, TscTimer};

const BOOT_MENU: BootMenu = BootMenu::Countdown {
    seconds: NonZeroU8::new(3).unwrap(),
};

/// crabios logs through the `log` crate; print its records as fstart's own.
struct FstartLog;

impl log::Log for FstartLog {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        // `log::max_level` is fstart's (see `launch`).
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

struct Cf9Reset;

impl ResetHandler for Cf9Reset {
    fn reset(&self) -> ! {
        fstart_arch::x86::boot::system_reset(true)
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
        log::set_max_level(machine::log_level());
    }

    let memory: heapless::Vec<_, { MAX_E820_ENTRIES + 2 }> = (description.memory.iter())
        .map(|entry| {
            machine::region(
                Range::new(entry.addr, entry.size),
                machine::e820_type(entry.kind),
            )
        })
        .chain(machine::platform_regions(description))
        .collect();
    let live: heapless::Vec<_, 5> = machine::live_ranges()
        .iter()
        .filter_map(|range| PhysRange::new(range.base, range.base + range.size))
        .collect();
    let ecam = machine::ecam_regions(description);
    let framebuffer = description.framebuffer.map(machine::framebuffer);
    // The BIOS services keep the timer.
    static TIMER: spin::Once<TscTimer> = spin::Once::new();
    // crabios resets the UART's FIFOs.
    fstart_log::flush();
    // Without a UART only the log keeps fstart's console.
    let console = description.uart().map_or(Console::None, |port| {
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
            time: TimeSource::Platform(TIMER.call_once(TscTimer::new)),
            framebuffer,
            pci_ecam_regions: &ecam,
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
