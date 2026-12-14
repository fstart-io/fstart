//! Separate runtime mechanisms and boot-firmware memory ownership.
use super::{MemoryRegion, MemoryType, RuntimePlatformConfig};
use fstart_core::description::RuntimeReset;

pub(super) const EMPTY_REGION: MemoryRegion = MemoryRegion {
    base: 0,
    size: 0,
    region_type: MemoryType::Reserved,
};

/// The MMIO the run-time reset mechanism of `platform` writes, retained
/// for the OS's run-time services: an AMD FCH's ACPI-MMIO page.
pub(super) fn external_range(
    platform: Option<RuntimeReset>,
) -> Option<crabefi::RuntimeExternalRange> {
    match platform? {
        RuntimeReset::AmdFch { acpi_mmio } => Some(crabefi::RuntimeExternalRange {
            physical_base: acpi_mmio & !0xfff,
            byte_len: 0x1000,
            // Uncached, reachable at run time.
            attributes: 1 | 1 << 63,
        }),
        _ => None,
    }
}

/// The run-time mechanisms; the reset per `platform` (its ACPI-MMIO page
/// among `external`, [`external_range`]).
pub(super) fn runtime_platform_config(
    deferred_buffer: crabefi::DeferredBufferConfig,
    runtime_reset: Option<crabefi::RuntimeResetConfig>,
    platform: Option<RuntimeReset>,
    external: &[crabefi::RuntimeExternalRange],
) -> RuntimePlatformConfig<'_> {
    #[cfg(target_arch = "x86_64")]
    let (time, reset, reset_port) = match platform {
        Some(RuntimeReset::AmdFch { acpi_mmio }) => (
            crabefi::time_mechanism::X86_CMOS,
            crabefi::reset_mechanism::X86_AMD_FCH,
            acpi_mmio,
        ),
        _ => (
            crabefi::time_mechanism::X86_CMOS,
            crabefi::reset_mechanism::X86_LEGACY,
            0xcf9,
        ),
    };
    #[cfg(not(target_arch = "x86_64"))]
    let _ = platform;
    #[cfg(target_arch = "aarch64")]
    let (time, reset, reset_port) = (
        // No runtime-MMIO reservation API is available at the pinned revision.
        // Do not pass an RTC address the OS is not required to retain/map.
        crabefi::time_mechanism::UNSUPPORTED,
        // The fstart UEFI flow installs TF-A at EL3 before launching CrabEFI.
        crabefi::reset_mechanism::PSCI_SMC,
        0,
    );
    #[cfg(target_arch = "riscv64")]
    let (time, reset, reset_port) = (
        crabefi::time_mechanism::UNSUPPORTED,
        crabefi::reset_mechanism::SBI_SRST,
        0,
    );
    RuntimePlatformConfig {
        time: crabefi::RuntimeTimeConfig {
            mechanism: time,
            reserved: 0,
            io_or_mmio_base: 0,
        },
        reset: runtime_reset.unwrap_or(crabefi::RuntimeResetConfig {
            mechanism: reset,
            reserved: 0,
            io_or_mmio_base: reset_port,
        }),
        external_ranges: external,
        deferred_buffer,
        // No payload MM: the runtime image keeps the variable store itself.
        mm_proxy: crabefi::MmProxyConfig::default(),
    }
}

/// Reserve initialized image/rodata, copied data, BSS, heap, and stack as
/// separate regions. These are boot-firmware reservations, not runtime
/// code/data. CrabEFI allocates and describes the separate runtime image
/// itself.
///
/// Each live area is reserved individually: merging them into one span (e.g.
/// BSS start through stack top) would swallow the idle RAM between heap and
/// stack and starve UEFI loaders (GRUB aborts when it cannot satisfy its
/// allocations below 4 GiB).
pub(super) fn firmware_reservations() -> [MemoryRegion; 5] {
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
    let heap_base = core::ptr::addr_of!(_FSTART_HEAP) as u64;
    // SAFETY: linker-emitted pointer-sized constant holding the heap size.
    let heap_size = unsafe { core::ptr::read(core::ptr::addr_of!(_FSTART_HEAP_SIZE)) } as u64;
    regions_from_bounds([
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
        (heap_base, heap_base.saturating_add(heap_size)),
        (
            core::ptr::addr_of!(_stack_bottom) as u64,
            core::ptr::addr_of!(_stack_top) as u64,
        ),
    ])
}

fn regions_from_bounds<const N: usize>(mut bounds: [(u64, u64); N]) -> [MemoryRegion; N] {
    bounds.sort_unstable_by_key(|&(base, _)| base);
    let mut regions = [EMPTY_REGION; N];
    let mut count = 0;
    for (start, end) in bounds {
        assert!(end >= start, "reversed firmware memory bounds");
        if start == end {
            continue;
        }
        let base = start & !0xfff;
        let end = end.checked_add(0xfff).expect("firmware memory overflow") & !0xfff;
        if count != 0 {
            let previous = &mut regions[count - 1];
            let previous_end = previous.base + previous.size;
            if base <= previous_end {
                previous.size = end.max(previous_end) - previous.base;
                continue;
            }
        }
        regions[count] = MemoryRegion {
            base,
            size: end - base,
            region_type: MemoryType::Reserved,
        };
        count += 1;
    }
    regions
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    #[test]
    fn selected_runtime_bundle_reports_its_effective_profile() {
        let source = crabefi::BUNDLED_RUNTIME_IMAGE;
        assert_eq!(&source.bytes[..8], b"CRABRTI\0");
        // Upstream removed version fields: architecture is now at offset 8,
        // and feature bits are at offset 32 in the normalized image header.
        let bits = u64::from_le_bytes(source.bytes[32..40].try_into().unwrap());
        assert_eq!(bits & 15, 15);
        assert_eq!(bits & !31, 0);
        // The integration gate compares this with the effective Cargo graph,
        // not with the host's requested profile (Full legitimately unifies up).
        std::println!(
            "CRAB_RUNTIME_PROFILE bytes={} bits={} sha256={:02x?}",
            source.bytes.len(),
            bits,
            source.expected_sha256
        );
    }

    #[test]
    fn firmware_reservations_are_not_returned_as_allocatable_ram() {
        let reserved = regions_from_bounds([
            (0x4000000, 0x4008123),
            (0x4008100, 0x4008123),
            (0x4400000, 0x5000000),
        ]);
        let mut output = [EMPTY_REGION; 16];
        let ram = super::super::E820Entry {
            addr: 0x100000,
            size: 0x7f00000,
            kind: 1,
        };
        let count = super::super::build_efi_memory_map_from_e820(&[ram], &reserved, &mut output);
        assert!(
            output[..count]
                .iter()
                .filter(|r| r.region_type == MemoryType::Ram)
                .all(|r| {
                    reserved
                        .iter()
                        .filter(|s| s.size != 0)
                        .all(|s| r.base + r.size <= s.base || s.base + s.size <= r.base)
                })
        );
        assert!(
            output[..count]
                .iter()
                .any(|r| r.region_type == MemoryType::Ram
                    && r.base == 0x4009000
                    && r.base + r.size == 0x4400000)
        );
    }

    #[test]
    fn reserves_compact_ram_and_xip_without_covering_the_address_gap() {
        let spans = |bounds| regions_from_bounds(bounds).map(|r| (r.base, r.size));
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

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn an_amd_fch_resets_through_its_retained_acpi_mmio_page() {
        let platform = Some(RuntimeReset::AmdFch {
            acpi_mmio: 0xfed8_0000,
        });
        let range = external_range(platform).unwrap();
        assert_eq!((range.physical_base, range.byte_len), (0xfed8_0000, 0x1000));
        assert_ne!(range.attributes & 1 << 63, 0);
        let config = runtime_platform_config(platform, core::slice::from_ref(&range));
        assert_eq!(
            config.reset.mechanism,
            crabefi::reset_mechanism::X86_AMD_FCH
        );
        assert_eq!(config.reset.io_or_mmio_base, 0xfed8_0000);
        assert_eq!(config.external_ranges, [range]);
        // Without one, CF9h.
        assert_eq!(external_range(Some(RuntimeReset::Cf9)), None);
        let config = runtime_platform_config(None, &[]);
        assert_eq!(config.reset.mechanism, crabefi::reset_mechanism::X86_LEGACY);
        assert_eq!(config.reset.io_or_mmio_base, 0xcf9);
    }

    #[test]
    fn no_unbacked_runtime_mmio_or_implicit_retained_journal() {
        let config =
            runtime_platform_config(crabefi::DeferredBufferConfig::disabled(), None, None, &[]);
        assert!(config.external_ranges.is_empty());
        assert_eq!(config.deferred_buffer.base, 0);
        assert_eq!(config.deferred_buffer.size, 0);
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn reset_override_reaches_the_runtime_image() {
        let reset = crabefi::RuntimeResetConfig {
            mechanism: crabefi::reset_mechanism::X86_LEGACY,
            reserved: 0,
            io_or_mmio_base: 0x1234,
        };
        let runtime =
            runtime_platform_config(crabefi::DeferredBufferConfig::disabled(), Some(reset));
        assert_eq!(runtime.reset.mechanism, reset.mechanism);
        assert_eq!(runtime.reset.io_or_mmio_base, reset.io_or_mmio_base);
    }

    #[test]
    fn deferred_buffer_requires_backing_store_and_aligned_range() {
        use fstart_core::description::Range;
        let valid = Range::new(0x75c0_0000, super::super::DEFERRED_BUFFER_SIZE);
        // Never enable a retained journal without persistent storage.
        let without_storage = deferred_buffer_config(false, Some(valid));
        assert_eq!((without_storage.base, without_storage.size), (0, 0));
        // Unaligned or zero ranges are ignored rather than panicking.
        for bad in [
            Range::new(0, 0x2_0000),
            Range::new(0x75c0_0000, 0),
            Range::new(0x75c0_0001, 0x2_0000),
            Range::new(0x75c0_0000, 0x1001),
        ] {
            let cfg = deferred_buffer_config(true, Some(bad));
            assert_eq!((cfg.base, cfg.size), (0, 0));
        }
        let enabled = deferred_buffer_config(true, Some(valid));
        let runtime = runtime_platform_config(enabled, None);
        assert!(runtime.external_ranges.is_empty());
        assert_eq!(runtime.deferred_buffer.base, 0x75c0_0000);
        assert_eq!(
            runtime.deferred_buffer.size,
            super::super::DEFERRED_BUFFER_SIZE as usize
        );
    }
}

pub(super) fn deferred_buffer_config(
    has_variable_storage: bool,
    range: Option<fstart_core::description::Range>,
) -> crabefi::DeferredBufferConfig {
    let Some(range) = range.filter(|_| has_variable_storage) else {
        return crabefi::DeferredBufferConfig::disabled();
    };
    let Ok(size) = usize::try_from(range.size) else {
        return crabefi::DeferredBufferConfig::disabled();
    };
    if range.base == 0
        || size == 0
        || !range.base.is_multiple_of(0x1000)
        || !size.is_multiple_of(0x1000)
        || range.base.checked_add(range.size).is_none()
    {
        return crabefi::DeferredBufferConfig::disabled();
    }
    crabefi::DeferredBufferConfig {
        base: range.base,
        size,
    }
}
