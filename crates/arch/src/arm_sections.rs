//! The first-level translation table of the 32-bit ARM cores, with 1 MiB
//! sections in the short descriptor format.

/// One descriptor per 1 MiB section.
#[repr(C, align(16384))]
pub struct TranslationTable([u32; 4096]);

impl TranslationTable {
    pub const fn new() -> Self {
        Self([0; 4096])
    }

    /// Map the address space flat, with full access in domain 0. Sections
    /// wholly inside a `cached` range (start, size) get the descriptor bits
    /// `in_range`, all others `outside`. Returns the table's address.
    pub(crate) fn map_flat(
        &mut self,
        cached: &[(u64, u64)],
        in_range: u32,
        outside: u32,
    ) -> *const u32 {
        const MIB: u64 = 1 << 20;
        const SECTION: u32 = 0b11 << 10 | 0b10;
        for (section, entry) in (0u64..).zip(self.0.iter_mut()) {
            let start = section * MIB;
            let wholly = |&(base, size): &(u64, u64)| base <= start && start + MIB <= base + size;
            let attributes = if cached.iter().any(wholly) {
                in_range
            } else {
                outside
            };
            *entry = start as u32 | SECTION | attributes;
        }
        self.0.as_ptr()
    }
}

impl Default for TranslationTable {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::boxed::Box;

    #[test]
    fn only_whole_sections_are_cached() {
        let mut table = Box::new(TranslationTable::new());
        table.map_flat(&[(0x2000_0000, 0x18_0000)], 1 << 3, 1 << 4);
        assert_eq!(table.0[0x200], 0x2000_0c0a);
        assert_eq!(table.0[0x201], 0x2010_0c12);
        assert_eq!(table.0[0x1ff], 0x1ff0_0c12);
        assert_eq!(table.0[0xfff], 0xfff0_0c12);
    }
}
