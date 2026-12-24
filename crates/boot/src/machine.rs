//! fstart's description of the machine in the types of the driver crates
//! that CrabEFI and crabios share.

use crabefi_drivers::platform::MAX_ECAM_REGIONS;
pub use crabefi_drivers::platform::{EcamReadWidth, PciEcamRegion};
pub use crabefi_memmap::{MemoryRegion, RegionType as MemoryType};
pub use crabefi_ui::FramebufferConfig;

use fstart_core::description::{Description, PciRootInfo, Range};
use fstart_core::services::FramebufferInfo;

#[must_use]
pub const fn region(range: Range, region_type: MemoryType) -> MemoryRegion {
    MemoryRegion {
        base: range.base,
        size: range.size,
        region_type,
    }
}

/// The memory type of an e820 `kind`; what is not known is reserved.
#[must_use]
pub const fn e820_type(kind: u32) -> MemoryType {
    use fstart_core::services::memory_detect::E820Kind;
    const RAM: u32 = E820Kind::Ram as u32;
    const ACPI: u32 = E820Kind::Acpi as u32;
    const NVS: u32 = E820Kind::Nvs as u32;
    match kind {
        RAM => MemoryType::Ram,
        ACPI => MemoryType::AcpiReclaimable,
        NVS => MemoryType::AcpiNvs,
        _ => MemoryType::Reserved,
    }
}

/// The memory a linked-in payload shares with the stage it runs in: the
/// stage's initialized image/rodata, copied data, BSS, the translation tables
/// of an AArch64 stage, heap and stack, page aligned; unused entries are
/// empty.
///
/// Each live area is reported individually: merging them into one span (e.g.
/// BSS start through stack top) would swallow the idle RAM between heap and
/// stack and starve loaders (GRUB aborts when it cannot satisfy its
/// allocations below 4 GiB).
pub(crate) fn live_ranges() -> [Range; 6] {
    unsafe extern "C" {
        static _text_start: u8;
        static _binary_end: u8;
        static _data_start: u8;
        static _data_end: u8;
        static _bss_start: u8;
        static _bss_end: u8;
        static _FSTART_HEAP: u8;
        static _FSTART_HEAP_SIZE: usize;
        static _stack_bottom: u8;
        static _stack_top: u8;
    }
    #[cfg(target_arch = "aarch64")]
    let page_tables = {
        unsafe extern "C" {
            static _page_tables_start: u8;
            static _page_tables_end: u8;
        }
        (
            core::ptr::addr_of!(_page_tables_start) as u64,
            core::ptr::addr_of!(_page_tables_end) as u64,
        )
    };
    #[cfg(not(target_arch = "aarch64"))]
    let page_tables = (0, 0);
    let heap_base = core::ptr::addr_of!(_FSTART_HEAP) as u64;
    // SAFETY: linker-emitted pointer-sized constant holding the heap size.
    let heap_size = unsafe { core::ptr::read(core::ptr::addr_of!(_FSTART_HEAP_SIZE)) } as u64;
    from_bounds([
        (
            core::ptr::addr_of!(_text_start) as u64,
            core::ptr::addr_of!(_binary_end) as u64,
        ),
        (
            core::ptr::addr_of!(_data_start) as u64,
            core::ptr::addr_of!(_data_end) as u64,
        ),
        (
            core::ptr::addr_of!(_bss_start) as u64,
            core::ptr::addr_of!(_bss_end) as u64,
        ),
        page_tables,
        (heap_base, heap_base.saturating_add(heap_size)),
        (
            core::ptr::addr_of!(_stack_bottom) as u64,
            core::ptr::addr_of!(_stack_top) as u64,
        ),
    ])
}

pub(crate) fn from_bounds<const N: usize>(mut bounds: [(u64, u64); N]) -> [Range; N] {
    bounds.sort_unstable_by_key(|&(base, _)| base);
    let mut ranges = [Range::default(); N];
    let mut count = 0;
    for (start, end) in bounds {
        assert!(end >= start, "reversed firmware memory bounds");
        if start == end {
            continue;
        }
        let base = start & !0xfff;
        let end = end.checked_add(0xfff).expect("firmware memory overflow") & !0xfff;
        if count != 0 {
            let previous = &mut ranges[count - 1];
            let previous_end = previous.base + previous.size;
            if base <= previous_end {
                previous.size = end.max(previous_end) - previous.base;
                continue;
            }
        }
        ranges[count] = Range::new(base, end - base);
        count += 1;
    }
    ranges
}

/// The ECAM window of every PCI segment.
#[must_use]
pub fn ecam_regions(
    description: &Description<'_>,
) -> heapless::Vec<PciEcamRegion, MAX_ECAM_REGIONS> {
    (description.pci_roots.iter().copied().map(ecam)).collect()
}

/// fstart's base is that of bus 0, the drivers' that of `bus_start`.
const fn ecam(root: PciRootInfo) -> PciEcamRegion {
    PciEcamRegion {
        base: root.ecam_base + ((root.bus_start as u64) << 20),
        segment: root.segment,
        bus_start: root.bus_start,
        bus_end: root.bus_end,
        read_width: EcamReadWidth::Native,
    }
}

/// What an x86 payload must not allocate and the e820 may still call RAM:
/// the mounted firmware image and the ACPI tables.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[must_use]
pub fn platform_regions(description: &Description<'_>) -> heapless::Vec<MemoryRegion, 2> {
    core::iter::once(region(description.firmware, MemoryType::Reserved))
        .chain((description.acpi).map(|acpi| region(acpi.region, MemoryType::AcpiNvs)))
        .collect()
}

#[must_use]
pub const fn framebuffer(info: FramebufferInfo) -> FramebufferConfig {
    FramebufferConfig {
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
    }
}

/// The payload's log level: the `debug_level` option the stage resolved, but
/// never more than the build prints itself.
#[must_use]
pub(crate) fn log_level() -> log::LevelFilter {
    level_within(fstart_log::BUILD_VERBOSITY, fstart_log::max_level())
}

fn level_within(
    verbosity: Option<fstart_log::Verbosity>,
    level: fstart_log::Level,
) -> log::LevelFilter {
    use fstart_log::{Level, Verbosity};
    use log::LevelFilter;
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

/// The TSC, at the frequency the platform found: looking it up can take CPUID
/// and MSR reads, so it is read once.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub struct TscTimer {
    hz: u64,
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
impl TscTimer {
    #[must_use]
    pub fn new() -> Self {
        Self {
            hz: fstart_arch::x86::tsc_frequency_hz(),
        }
    }
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
impl Default for TscTimer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
impl crabefi_drivers::platform::Timer for TscTimer {
    fn current_ticks(&self) -> u64 {
        fstart_arch::x86::rdtsc()
    }

    fn ticks_per_second(&self) -> u64 {
        self.hz
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ecam_region_starts_at_its_first_bus() {
        let region = ecam(PciRootInfo {
            segment: 1,
            ecam_base: 0xe000_0000,
            bus_start: 0x40,
            bus_end: 0x7f,
        });
        assert_eq!(region.base, 0xe400_0000);
        assert_eq!(region.byte_len(), Some(0x400_0000));
    }

    #[test]
    fn payloads_log_at_fstarts_level_within_the_build() {
        use fstart_log::{Level, Verbosity};
        use log::LevelFilter;
        assert_eq!(level_within(None, Level::Trace), LevelFilter::Trace);
        assert_eq!(level_within(None, Level::Warn), LevelFilter::Warn);
        let info = Some(Verbosity::Max(Level::Info));
        assert_eq!(level_within(info, Level::Error), LevelFilter::Error);
        assert_eq!(level_within(info, Level::Trace), LevelFilter::Info);
        assert_eq!(
            level_within(Some(Verbosity::Off), Level::Error),
            LevelFilter::Off
        );
    }

    #[test]
    fn reserves_compact_ram_and_xip_without_covering_the_address_gap() {
        let spans = |bounds| from_bounds(bounds).map(|r| (r.base, r.size));
        assert_eq!(
            spans([
                (0x4000000, 0x4008123),
                (0x4008100, 0x4008123),
                (0x4400000, 0x5000000)
            ]),
            [(0x4000000, 0x9000), (0x4400000, 0xc00000), (0, 0)]
        );
        assert_eq!(
            spans([
                (0xfff00000, 0xfff12345),
                (0x100000, 0x101234),
                (0x101234, 0x120000)
            ]),
            [(0x100000, 0x20000), (0xfff00000, 0x13000), (0, 0)]
        );
    }
}
