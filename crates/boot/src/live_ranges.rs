//! The memory a linked-in payload shares with the stage it runs in.

use fstart_core::description::Range;

/// The stage's initialized image/rodata, copied data, BSS, heap and stack,
/// page aligned; unused entries are empty.
///
/// Each live area is reported individually: merging them into one span (e.g.
/// BSS start through stack top) would swallow the idle RAM between heap and
/// stack and starve loaders (GRUB aborts when it cannot satisfy its
/// allocations below 4 GiB).
pub(crate) fn current() -> [Range; 5] {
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

#[cfg(test)]
mod tests {
    use super::*;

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
