//! Assembly-patched x86_64 split prolog/body configuration block.

use zerocopy::byteorder::{LE, U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

pub const PROLOG_CONFIG_MAGIC: [u8; 8] = *b"FSTPROLG";
pub const PROLOG_CONFIG_VERSION: u32 = 2;
pub const PROLOG_CONFIG_SIZE: usize = core::mem::size_of::<PrologConfig>();

/// Reserved prolog RAM layout (offsets relative to [`PrologConfig::tables_base`]).
///
/// The span is disjoint from the body's image, BSS, heap, and stack:
/// - `[0x0000..0x8000)`: 8 pages for RO's initial prolog page tables
///   (PML4, PDPT, PD0..PD3, PD_ALIAS, PT_ALIAS).
/// - `[0x8000..0xc000)`: 4 pages for a slot's `XipAliasTables`, built while RO
///   still executes on its own alias tables.
/// - `[0xc000..0xd000)`: 1 page for the RO-to-slot handoff record.
pub const PROLOG_TABLES_SIZE: u64 = 8 * 4096;
pub const SLOT_ALIAS_TABLES_OFFSET: u64 = PROLOG_TABLES_SIZE;
pub const SLOT_ALIAS_TABLES_SIZE: u64 = 4 * 4096;
pub const HANDOFF_OFFSET: u64 = SLOT_ALIAS_TABLES_OFFSET + SLOT_ALIAS_TABLES_SIZE;
/// With page tables in ROM, CAR needs only the record, not another page.
/// Reserve two cache lines, checked against ActiveSlotHandoff by the stage.
pub const CAR_HANDOFF_SIZE: u64 = 128;
pub const HANDOFF_SIZE: u64 = 4096;
pub const PROLOG_RAM_MIN_SIZE: u64 = HANDOFF_OFFSET + HANDOFF_SIZE;

/// A cache-as-RAM body is within RIP-relative reach of the reset code and
/// CAR, but outside the identity map of the low 4 GiB.
pub const CAR_ALIAS: u64 = 5 << 30;
pub const CAR_ALIAS_SIZE: u64 = 2 << 20;
/// RO needs eight table pages, one for reset setup and the vector page. Only a
/// slotted image emits the two other roots, below RO's, and rounds the
/// reservation up to a whole number of 64 KiB protection blocks.
pub const CAR_RESET_SIZE: u64 = PROLOG_TABLES_SIZE + 2 * 4096;
pub const CAR_PROLOG_SIZE: u64 =
    (CAR_RESET_SIZE + 2 * SLOT_ALIAS_TABLES_SIZE).next_multiple_of(65536);
pub const CAR_SLOT_TABLES: u64 = (1 << 32) - CAR_PROLOG_SIZE;
/// The bootblock and its successors see the same record in the reset page.
pub const PROLOG_CONFIG_ADDR: u64 = (1 << 32) - 0x200;

/// Assembly-patched `_fstart_prolog_config` in identity-mapped RO prolog (< 4 GiB).
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C, align(8))]
pub struct PrologConfig {
    pub magic: [u8; 8],
    pub version: U32<LE>,
    /// RO's prebuilt PML4 in flash, or zero when the prolog builds tables in RAM.
    pub rom_tables: U32<LE>,
    pub region_base: U64<LE>,
    pub region_size: U64<LE>,
    pub body_offset: U64<LE>,
    pub body_size: U64<LE>,
    pub body_entry: U64<LE>,
    pub tables_base: U64<LE>,
    pub flash_base: U64<LE>,
    pub flash_size: U64<LE>,
    /// `0` = plain, `1` = RO/A, `2` = RO/A/B.
    pub slot_count: U32<LE>,
    pub slot_a_offset: U32<LE>,
    pub slot_a_size: U32<LE>,
    pub slot_b_offset: U32<LE>,
    pub slot_b_size: U32<LE>,
    pub prolog_ram_size: U32<LE>,
}

const _: () = {
    assert!(PROLOG_CONFIG_SIZE == 104);
    assert!(core::mem::align_of::<PrologConfig>() == 8);
    assert!(core::mem::offset_of!(PrologConfig, magic) == 0x00);
    assert!(core::mem::offset_of!(PrologConfig, version) == 0x08);
    assert!(core::mem::offset_of!(PrologConfig, rom_tables) == 0x0c);
    assert!(core::mem::offset_of!(PrologConfig, region_base) == 0x10);
    assert!(core::mem::offset_of!(PrologConfig, region_size) == 0x18);
    assert!(core::mem::offset_of!(PrologConfig, body_offset) == 0x20);
    assert!(core::mem::offset_of!(PrologConfig, body_size) == 0x28);
    assert!(core::mem::offset_of!(PrologConfig, body_entry) == 0x30);
    assert!(core::mem::offset_of!(PrologConfig, tables_base) == 0x38);
    assert!(core::mem::offset_of!(PrologConfig, flash_base) == 0x40);
    assert!(core::mem::offset_of!(PrologConfig, flash_size) == 0x48);
    assert!(core::mem::offset_of!(PrologConfig, slot_count) == 0x50);
    assert!(core::mem::offset_of!(PrologConfig, slot_a_offset) == 0x54);
    assert!(core::mem::offset_of!(PrologConfig, slot_a_size) == 0x58);
    assert!(core::mem::offset_of!(PrologConfig, slot_b_offset) == 0x5c);
    assert!(core::mem::offset_of!(PrologConfig, slot_b_size) == 0x60);
    assert!(core::mem::offset_of!(PrologConfig, prolog_ram_size) == 0x64);
};

impl PrologConfig {
    /// Check that the block carries [`PROLOG_CONFIG_MAGIC`], a supported
    /// [`PROLOG_CONFIG_VERSION`], and coherent bounds.
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        let region_base = self.region_base.get();
        let region_size = self.region_size.get();
        let body_offset = self.body_offset.get();
        let body_size = self.body_size.get();
        let body_entry = self.body_entry.get();
        let tables_base = self.tables_base.get();
        let flash_base = self.flash_base.get();
        let flash_size = self.flash_size.get();
        let slot_count = self.slot_count.get();
        let slot_a_offset = self.slot_a_offset.get();
        let slot_a_size = self.slot_a_size.get();
        let slot_b_offset = self.slot_b_offset.get();
        let slot_b_size = self.slot_b_size.get();
        let prolog_ram_size = self.prolog_ram_size.get() as u64;

        let Some(region_end) = region_base.checked_add(region_size) else {
            return false;
        };
        let Some(body_end) = body_offset.checked_add(body_size) else {
            return false;
        };
        let Some(flash_end) = flash_base.checked_add(flash_size) else {
            return false;
        };
        let Some(prolog_ram_end) = tables_base.checked_add(prolog_ram_size) else {
            return false;
        };
        let rom = self.rom_tables.get() as u64;
        let tables_ok = if rom == 0 {
            prolog_ram_size >= PROLOG_RAM_MIN_SIZE && prolog_ram_size.is_multiple_of(4096)
        } else {
            rom == (1 << 32) - CAR_RESET_SIZE
                && rom >= region_end
                && (slot_count == 0 || region_end <= CAR_SLOT_TABLES)
                && body_entry == CAR_ALIAS
                && body_size <= CAR_ALIAS_SIZE
                && prolog_ram_size == CAR_HANDOFF_SIZE
        };
        let slots_ok = match slot_count {
            0 => slot_a_offset == 0 && slot_a_size == 0 && slot_b_offset == 0 && slot_b_size == 0,
            1 => slot_a_size != 0 && slot_b_offset == 0 && slot_b_size == 0,
            2 => slot_a_size != 0 && slot_b_size == slot_a_size,
            _ => false,
        };
        u64::from_ne_bytes(self.magic) == u64::from_ne_bytes(PROLOG_CONFIG_MAGIC)
            && self.version.get() == PROLOG_CONFIG_VERSION
            && tables_ok
            && flash_base.is_multiple_of(4096)
            && flash_size != 0
            && flash_size.is_multiple_of(4096)
            && flash_end == (1u64 << 32)
            && region_base >= flash_base
            && region_base.is_multiple_of(4096)
            && region_size != 0
            && region_size.is_multiple_of(4096)
            && region_end <= (1u64 << 32)
            && body_offset.is_multiple_of(4096)
            && body_size != 0
            && body_end <= region_size
            && body_entry != 0
            && tables_base.is_multiple_of(4096)
            && prolog_ram_end <= (1u64 << 32)
            && slots_ok
    }

    /// Decode and validate one fixed-size [`PrologConfig`] from raw bytes.
    #[must_use]
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let cfg = Self::read_from_bytes(bytes).ok()?;
        cfg.is_valid().then_some(cfg)
    }

    /// Read and validate a build-patched [`PrologConfig`] using volatile loads
    /// so the compiler cannot constant-fold the linked zero placeholder.
    ///
    /// # Safety
    /// The `PROLOG_CONFIG_SIZE` bytes must stay readable while this snapshot is
    /// taken.
    #[must_use]
    pub unsafe fn read_volatile(data: &[u8]) -> Option<Self> {
        if data.len() != PROLOG_CONFIG_SIZE {
            return None;
        }
        let mut bytes = [0u8; PROLOG_CONFIG_SIZE];
        for (index, byte) in bytes.iter_mut().enumerate() {
            // SAFETY: the checked input slice contains every index.
            *byte = unsafe { crate::mmio::read8(data.as_ptr().add(index)) };
        }
        Self::parse(&bytes)
    }

    /// The prebuilt CR3 mapping exactly this slot's stage at the alias. The
    /// prolog maps the window, not the length of the factory image, so a
    /// replacement may grow up to the end of the slot or the alias.
    #[must_use]
    pub fn slot_rom_cr3(&self, phys: u64, len: u64) -> Option<u64> {
        let rom = u64::from(self.rom_tables.get());
        if rom == 0 || !self.is_valid() || !(1..=CAR_ALIAS_SIZE).contains(&len) {
            return None;
        }
        let offset = self.body_offset.get();
        let end = offset.checked_add(len)?;
        [
            (self.slot_a_offset, self.slot_a_size),
            (self.slot_b_offset, self.slot_b_size),
        ]
        .into_iter()
        .enumerate()
        .find_map(|(i, (start, size))| {
            let base = self.flash_base.get() + u64::from(start.get());
            (end <= u64::from(size.get())
                && base + u64::from(size.get()) <= self.region_base.get()
                && base + offset == phys)
                .then_some(CAR_SLOT_TABLES + i as u64 * SLOT_ALIAS_TABLES_SIZE)
        })
    }

    /// Physical address of the RO-to-slot handoff page in reserved prolog RAM.
    #[must_use]
    pub const fn handoff_addr(&self) -> u64 {
        // With all page tables in flash the handoff is the only CAR page.
        self.tables_base.get()
            + if self.rom_tables.get() == 0 {
                HANDOFF_OFFSET
            } else {
                0
            }
    }

    /// Whether `[ptr .. ptr + len)` sits inside the reserved handoff page of
    /// this prolog RAM span.
    #[must_use]
    pub const fn contains_handoff(&self, ptr: u64, len: u64) -> bool {
        let base = self.handoff_addr();
        let Some(end) = ptr.checked_add(len) else {
            return false;
        };
        let size = if self.rom_tables.get() == 0 {
            HANDOFF_SIZE
        } else {
            CAR_HANDOFF_SIZE
        };
        ptr >= base && end <= base + size
    }

    /// Byte offset of RO's FFS region within the flash window (writable flash
    /// capacity below RO).
    #[must_use]
    pub const fn ro_flash_offset(&self) -> Option<u32> {
        let Some(off) = self.region_base.get().checked_sub(self.flash_base.get()) else {
            return None;
        };
        if off <= u32::MAX as u64 {
            Some(off as u32)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_plain() -> PrologConfig {
        PrologConfig {
            magic: PROLOG_CONFIG_MAGIC,
            version: U32::new(PROLOG_CONFIG_VERSION),
            rom_tables: U32::new(0),
            region_base: U64::new(0xff10_0000),
            region_size: U64::new(0x00ef_8000),
            body_offset: U64::new(0x1000),
            body_size: U64::new(0x2_0000),
            body_entry: U64::new(0x0100_0000),
            tables_base: U64::new(0x00fe_0000),
            flash_base: U64::new(0xff00_0000),
            flash_size: U64::new(0x0100_0000),
            slot_count: U32::new(0),
            slot_a_offset: U32::new(0),
            slot_a_size: U32::new(0),
            slot_b_offset: U32::new(0),
            slot_b_size: U32::new(0),
            prolog_ram_size: U32::new(0x1_0000),
        }
    }

    #[test]
    fn round_trip_volatile_read_and_header_rejections() {
        let cfg = sample_plain();
        assert!(cfg.is_valid());
        let bytes = cfg.as_bytes();
        assert_eq!(bytes.len(), PROLOG_CONFIG_SIZE);
        // SAFETY: local byte slice stays readable during the call.
        assert_eq!(unsafe { PrologConfig::read_volatile(bytes) }, Some(cfg));
        assert!(PrologConfig::parse(&bytes[..PROLOG_CONFIG_SIZE - 1]).is_none());

        for bad in [
            PrologConfig {
                magic: *b"BADMAGIC",
                ..cfg
            },
            PrologConfig {
                version: U32::new(PROLOG_CONFIG_VERSION + 1),
                ..cfg
            },
            PrologConfig {
                version: U32::new(0),
                ..cfg
            },
            PrologConfig {
                rom_tables: U32::new(1),
                ..cfg
            },
            PrologConfig {
                slot_count: U32::new(3),
                ..cfg
            },
            PrologConfig {
                slot_a_offset: U32::new(0x2000),
                ..cfg
            },
        ] {
            assert!(!bad.is_valid());
            assert!(PrologConfig::parse(bad.as_bytes()).is_none());
            // SAFETY: local byte slice stays readable during the call.
            assert!(unsafe { PrologConfig::read_volatile(bad.as_bytes()) }.is_none());
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// `PrologConfig::parse` never panics on arbitrary bytes, every accepted
    /// config satisfies `is_valid()`, and accepted configs round-trip cleanly.
    #[kani::proof]
    fn verify_prolog_config_parse_never_panics_and_round_trips() {
        let bytes: [u8; PROLOG_CONFIG_SIZE] = kani::any();
        if let Some(cfg) = PrologConfig::parse(&bytes) {
            assert!(cfg.is_valid());
            assert_eq!(PrologConfig::parse(cfg.as_bytes()), Some(cfg));
            assert!(cfg.ro_flash_offset().is_some());
        }
    }
}
