//! Memory detection service and e820 map state.

use super::ServiceError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum E820Kind {
    Ram = 1,
    Reserved = 2,
    Acpi = 3,
    Nvs = 4,
    Unusable = 5,
}

#[derive(Debug, Clone, Copy)]
#[repr(C, packed)]
pub struct E820Entry {
    pub addr: u64,
    pub size: u64,
    pub kind: u32,
}

impl E820Entry {
    pub const fn zeroed() -> Self {
        Self {
            addr: 0,
            size: 0,
            kind: 0,
        }
    }

    pub const fn new(addr: u64, size: u64, kind: E820Kind) -> Self {
        Self {
            addr,
            size,
            kind: kind as u32,
        }
    }

    /// True when this entry describes usable RAM.
    pub const fn is_ram(&self) -> bool {
        self.kind == E820Kind::Ram as u32
    }

    /// Exclusive end address of this entry, saturating on overflow.
    pub const fn end(&self) -> u64 {
        self.addr.saturating_add(self.size)
    }
}

/// Build a conventional PC-compatible e820 map from chipset-discovered RAM
/// limits.
///
/// The caller supplies the top of usable low memory, TOLUD/top of low DRAM
/// decode, and TOUUD/top of reclaim/high memory.  The helper emits standard
/// legacy holes plus RAM/reserved ranges suitable for ACPI/SMBIOS/payload
/// handoff.
pub fn build_pc_compatible_e820(
    entries: &mut [E820Entry],
    usable_low_top: u32,
    touud: u64,
    tolud: u32,
) -> Result<usize, ServiceError> {
    if entries.len() < 8 {
        return Err(ServiceError::HardwareError);
    }

    let mut count = 0usize;
    // Keep page zero and legacy PC holes out of the EFI/OS allocator. This
    // mirrors coreboot's handoff: page zero, EBDA, VGA/option-ROM space, and
    // BIOS ROM are all reserved.
    entries[count] = E820Entry::new(0x0000_0000, 0x0000_1000, E820Kind::Reserved);
    count += 1;
    entries[count] = E820Entry::new(0x0000_1000, 0x0009_e000, E820Kind::Ram);
    count += 1;
    entries[count] = E820Entry::new(0x0009_f000, 0x0000_1000, E820Kind::Reserved);
    count += 1;
    entries[count] = E820Entry::new(0x000a_0000, 0x0005_0000, E820Kind::Reserved);
    count += 1;
    entries[count] = E820Entry::new(0x000f_0000, 0x0001_0000, E820Kind::Reserved);
    count += 1;

    let usable_low_top = u64::from(usable_low_top).max(0x0010_0000);
    let low_ram_size = usable_low_top.saturating_sub(0x0010_0000);
    if low_ram_size != 0 {
        entries[count] = E820Entry::new(0x0010_0000, low_ram_size, E820Kind::Ram);
        count += 1;
    }

    let top_reserved_size = u64::from(tolud).saturating_sub(usable_low_top);
    if top_reserved_size != 0 {
        entries[count] = E820Entry::new(usable_low_top, top_reserved_size, E820Kind::Reserved);
        count += 1;
    }

    let upper_ram_size = touud.saturating_sub(0x1_0000_0000);
    if upper_ram_size != 0 {
        entries[count] = E820Entry::new(0x1_0000_0000, upper_ram_size, E820Kind::Ram);
        count += 1;
    }

    Ok(count)
}

pub const MAX_E820_ENTRIES: usize = 128;

pub struct E820State {
    entries: [E820Entry; MAX_E820_ENTRIES],
    count: usize,
    total_ram: u64,
}

impl Default for E820State {
    fn default() -> Self {
        Self::new()
    }
}

impl E820State {
    pub const fn new() -> Self {
        Self {
            entries: [E820Entry::zeroed(); MAX_E820_ENTRIES],
            count: 0,
            total_ram: 0,
        }
    }

    pub fn entries_mut(&mut self) -> &mut [E820Entry; MAX_E820_ENTRIES] {
        &mut self.entries
    }

    pub fn set_detected(&mut self, count: usize, total_ram: u64) -> Result<(), ServiceError> {
        if count > MAX_E820_ENTRIES {
            return Err(ServiceError::InvalidParam);
        }
        self.count = count;
        self.total_ram = total_ram;
        Ok(())
    }

    pub fn entries(&self) -> &[E820Entry] {
        &self.entries[..self.count]
    }

    pub fn count(&self) -> usize {
        self.count
    }

    pub fn total_ram(&self) -> u64 {
        self.total_ram
    }

    /// Carve a reserved range out of RAM entries in-place.
    pub fn reserve_range(&mut self, base: u64, size: u64) -> Result<(), ServiceError> {
        self.reserve_range_as(base, size, E820Kind::Reserved)
    }

    /// Carve a range with `kind` out of RAM entries in-place; fails without
    /// modifying the map if it would exceed `MAX_E820_ENTRIES`.
    pub fn reserve_range_as(
        &mut self,
        base: u64,
        size: u64,
        kind: E820Kind,
    ) -> Result<(), ServiceError> {
        self.retype(base, size, kind, true)
    }

    /// Reserve `[base, base + size)` whatever it covers: the entries in it
    /// and the gaps between them become one reserved entry, and an entry
    /// that crosses either end keeps its part outside. For MMIO the OS must
    /// leave alone, such as the PCI ECAM window, which is in no entry until
    /// then. A result that doesn't fit leaves the map as it was.
    pub fn add_reserved(&mut self, base: u64, size: u64) -> Result<(), ServiceError> {
        if size == 0 {
            return Ok(());
        }
        let end = base.checked_add(size).ok_or(ServiceError::InvalidParam)?;
        let mut out = [E820Entry::zeroed(); MAX_E820_ENTRIES];
        let mut out_count = 0usize;
        // What the entries keep below the range, the reservation, what they
        // keep above it: the map is replaced only once all of it fits.
        for &entry in self.entries().iter().filter(|e| e.addr < base) {
            let size = entry.size.min(base - entry.addr);
            append_entry(&mut out, &mut out_count, E820Entry { size, ..entry })?;
        }
        append_entry(
            &mut out,
            &mut out_count,
            E820Entry::new(base, size, E820Kind::Reserved),
        )?;
        for &entry in self.entries() {
            let skip = end.saturating_sub(entry.addr);
            if skip < entry.size {
                append_entry(
                    &mut out,
                    &mut out_count,
                    E820Entry {
                        addr: entry.addr + skip,
                        size: entry.size - skip,
                        ..entry
                    },
                )?;
            }
        }
        self.entries = out;
        self.count = out_count;
        Ok(())
    }

    /// Give `[base, base + size)` the e820 `kind`, whatever it was before.
    /// Used for firmware-owned memory that changes role, such as returning
    /// an unused firmware window to RAM.
    pub fn set_range_kind(
        &mut self,
        base: u64,
        size: u64,
        kind: E820Kind,
    ) -> Result<(), ServiceError> {
        self.retype(base, size, kind, false)
    }

    fn retype(
        &mut self,
        base: u64,
        size: u64,
        kind: E820Kind,
        ram_only: bool,
    ) -> Result<(), ServiceError> {
        if size == 0 {
            return Ok(());
        }
        let end = base.checked_add(size).ok_or(ServiceError::InvalidParam)?;

        let mut out = [E820Entry::zeroed(); MAX_E820_ENTRIES];
        let mut out_count = 0usize;
        for entry in self.entries().iter().copied() {
            let entry_end = entry.addr.saturating_add(entry.size);
            if (ram_only && entry.kind != E820Kind::Ram as u32)
                || end <= entry.addr
                || base >= entry_end
            {
                append_entry(&mut out, &mut out_count, entry)?;
                continue;
            }

            if entry.addr < base {
                append_entry(
                    &mut out,
                    &mut out_count,
                    E820Entry {
                        size: base - entry.addr,
                        ..entry
                    },
                )?;
            }

            let res_base = entry.addr.max(base);
            let res_end = entry_end.min(end);
            if res_end > res_base {
                append_entry(
                    &mut out,
                    &mut out_count,
                    E820Entry::new(res_base, res_end - res_base, kind),
                )?;
            }

            if entry_end > end {
                append_entry(
                    &mut out,
                    &mut out_count,
                    E820Entry {
                        addr: end,
                        size: entry_end - end,
                        ..entry
                    },
                )?;
            }
        }

        self.entries = out;
        self.count = out_count;
        Ok(())
    }
}

fn append_entry(
    entries: &mut [E820Entry; MAX_E820_ENTRIES],
    count: &mut usize,
    entry: E820Entry,
) -> Result<(), ServiceError> {
    if entry.size == 0 {
        return Ok(());
    }
    if *count > 0 {
        let prev = &mut entries[*count - 1];
        if prev.kind == entry.kind && prev.addr.saturating_add(prev.size) == entry.addr {
            prev.size = prev.size.saturating_add(entry.size);
            return Ok(());
        }
    }
    *entries.get_mut(*count).ok_or(ServiceError::HardwareError)? = entry;
    *count += 1;
    Ok(())
}

pub trait MemoryDetector {
    fn detect_memory(&self, entries: &mut [E820Entry]) -> Result<usize, ServiceError>;

    fn total_ram_bytes(&self) -> Result<u64, ServiceError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserving_with_a_full_map_fails_without_truncating() {
        let mut map = E820State::new();
        for (idx, entry) in map.entries_mut().iter_mut().enumerate() {
            *entry = if idx == MAX_E820_ENTRIES - 1 {
                E820Entry::new(0x10_0000, 0x10_000, E820Kind::Ram)
            } else {
                E820Entry::new((idx as u64) * 0x2000, 0x1000, E820Kind::Reserved)
            };
        }
        assert_eq!(
            map.set_detected(MAX_E820_ENTRIES + 1, 0),
            Err(ServiceError::InvalidParam)
        );
        map.set_detected(MAX_E820_ENTRIES, 0).unwrap();
        assert_eq!(
            map.reserve_range(0x10_2000, 0x1000),
            Err(ServiceError::HardwareError)
        );
        assert_eq!(map.count(), MAX_E820_ENTRIES);
        let last = map.entries()[MAX_E820_ENTRIES - 1];
        let addr = last.addr;
        let size = last.size;
        assert_eq!(addr, 0x10_0000);
        assert_eq!(size, 0x10_000);
    }

    #[test]
    fn add_reserved_spans_entries_and_the_gap_between_them() {
        let mut map = E820State::new();
        map.entries_mut()[0] = E820Entry::new(0, 0x8000_0000, E820Kind::Ram);
        map.entries_mut()[1] = E820Entry::new(0x1_0000_0000, 0x8000_0000, E820Kind::Ram);
        map.set_detected(2, 0x1_0000_0000).unwrap();
        // From inside the first entry, over the gap, into the second.
        map.add_reserved(0x7000_0000, 0xa000_0000).unwrap();
        let want = [
            (0, 0x7000_0000, E820Kind::Ram as u32),
            (0x7000_0000, 0xa000_0000, E820Kind::Reserved as u32),
            (0x1_1000_0000, 0x7000_0000, E820Kind::Ram as u32),
        ];
        assert!(
            map.entries()
                .iter()
                .map(|e| (e.addr, e.size, e.kind))
                .eq(want)
        );
    }

    #[test]
    fn add_reserved_that_does_not_fit_leaves_the_map_whole() {
        // One free slot; a reservation inside an entry needs two, for itself
        // and for the entry's part above it.
        const USED: usize = MAX_E820_ENTRIES - 1;
        let mut map = E820State::new();
        for (i, entry) in map.entries_mut()[..USED].iter_mut().enumerate() {
            *entry = E820Entry::new(i as u64 * 0x2000, 0x1000, E820Kind::Ram);
        }
        map.set_detected(USED, 0).unwrap();
        assert_eq!(
            map.add_reserved(0x400, 0x100),
            Err(ServiceError::HardwareError)
        );
        assert!(
            map.entries()
                .iter()
                .map(|e| (e.addr, e.size, e.kind))
                .eq((0..USED as u64).map(|i| (i * 0x2000, 0x1000, E820Kind::Ram as u32)))
        );
    }

    #[test]
    fn reservation_splits_ram_without_losing_neighbors() {
        let mut map = E820State::new();
        map.entries_mut()[0] = E820Entry::new(0x1000, 0x4000, E820Kind::Ram);
        map.set_detected(1, 0x4000).unwrap();
        map.reserve_range_as(0x2000, 0x1000, E820Kind::Nvs).unwrap();
        assert_eq!(map.count(), 3);
        let kinds = [
            map.entries()[0].kind,
            map.entries()[1].kind,
            map.entries()[2].kind,
        ];
        assert_eq!(
            kinds,
            [
                E820Kind::Ram as u32,
                E820Kind::Nvs as u32,
                E820Kind::Ram as u32
            ]
        );
    }

    #[test]
    fn setting_a_range_kind_retypes_reserved_memory() {
        let mut map = E820State::new();
        map.entries_mut()[0] = E820Entry::new(0, 0x10_0000, E820Kind::Ram);
        map.set_detected(1, 0x10_0000).unwrap();
        // A firmware window: reserved, then mostly returned and partly NVS.
        map.reserve_range(0x4_0000, 0x4_0000).unwrap();
        map.set_range_kind(0x5_0000, 0x3_0000, E820Kind::Ram)
            .unwrap();
        map.set_range_kind(0x4_0000, 0x1000, E820Kind::Nvs).unwrap();
        let ranges: heapless::Vec<_, 8> = map
            .entries()
            .iter()
            .map(|e| (e.addr, e.size, e.kind))
            .collect();
        assert_eq!(
            ranges[..],
            [
                (0, 0x4_0000, E820Kind::Ram as u32),
                (0x4_0000, 0x1000, E820Kind::Nvs as u32),
                (0x4_1000, 0xf000, E820Kind::Reserved as u32),
                (0x5_0000, 0xb_0000, E820Kind::Ram as u32),
            ]
        );
    }
}
