//! Assembly-patched x86_64 split prolog/body configuration block.
//!
//! Placed in the identity-mapped RO prolog below 4 GiB and patched by image
//! assembly (`fstart-image-build`). Both the 32-bit/64-bit prolog assembly and
//! the 64-bit stage body read this wire struct directly.

use zerocopy::byteorder::{LE, U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

/// Magic identifying a patched [`PrologConfig`] block in `.prolog.config`.
pub const PROLOG_CONFIG_MAGIC: [u8; 8] = *b"FSTPROLG";

/// Current [`PrologConfig`] wire format version.
pub const PROLOG_CONFIG_VERSION: u32 = 1;

/// Encoded byte length of [`PrologConfig`].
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
pub const HANDOFF_SIZE: u64 = 4096;
pub const PROLOG_RAM_MIN_SIZE: u64 = HANDOFF_OFFSET + HANDOFF_SIZE;

/// The prolog RAM of an RO whose own page tables are in flash
/// ([`PrologConfig::rom_tables`]), for a cache-as-RAM too small for two sets:
/// - `[0x0000..0x4000)`: the `XipAliasTables` of the running body.
/// - `[0x4000..0x5000)`: the page directory of the GiB below 4 GiB, so that no
///   page walk reads the flash while the SPI controller writes it.
/// - `[0x5000..0x6000)`: the RO-to-slot handoff record.
pub const ROM_TABLES_TOP_OFFSET: u64 = SLOT_ALIAS_TABLES_SIZE;
pub const ROM_TABLES_HANDOFF_OFFSET: u64 = ROM_TABLES_TOP_OFFSET + 4096;
pub const ROM_TABLES_RAM_SIZE: u64 = ROM_TABLES_HANDOFF_OFFSET + HANDOFF_SIZE;

/// Where the body of a cache-as-RAM stage is linked: above 4 GiB, where nothing
/// is mapped before DRAM init, and within the 2 GiB a relative reference
/// reaches from the cache-as-RAM and the prolog, both right below 4 GiB.
pub const CAR_ALIAS: u64 = 0x1_4000_0000;

/// Assembly-patched prolog configuration block (`_fstart_prolog_config`),
/// placed in the identity-mapped RO prolog below 4 GiB.
///
/// RO writes this block once and is never updated in the field, while RW slots
/// are updated later. Every later slot build must accept every version an RO in
/// the field can carry.
///
/// The physical flash address of the body is `region_base + body_offset`, so
/// relocating RO's FFS image requires updating only `region_base` (and
/// `region_size` if the window size changes). When `slot_count` is `1` (RO/A)
/// or `2` (RO/A/B), the slot fields carry the RO-owned flash window and
/// `SLOT_STATE` / slot offsets so one compiled stage runs plain, RO/A, and
/// RO/A/B images.
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C, align(8))]
pub struct PrologConfig {
    /// Must equal [`PROLOG_CONFIG_MAGIC`].
    pub magic: [u8; 8],
    /// Wire format version ([`PROLOG_CONFIG_VERSION`]).
    pub version: U32<LE>,
    /// Physical address of RO's prebuilt page tables in flash, which map the low
    /// 4 GiB and RO's body at `body_entry`. 0: the prolog builds them in RAM.
    pub rom_tables: U32<LE>,
    /// Physical flash address of RO's FFS region (4 KiB-aligned, below 4 GiB).
    pub region_base: U64<LE>,
    /// Byte length of RO's FFS window in flash (nonzero, 4 KiB-aligned).
    pub region_size: U64<LE>,
    /// Byte offset of the body within RO's FFS region (4 KiB-aligned).
    pub body_offset: U64<LE>,
    /// Byte length of the body (nonzero).
    pub body_size: U64<LE>,
    /// Virtual entry address of the body (DRAM address or XIP alias vaddr).
    pub body_entry: U64<LE>,
    /// Reserved 4 KiB-aligned RAM/CAR address for the prolog's initial tables
    /// and RO-to-slot handoff data.
    pub tables_base: U64<LE>,
    /// Physical base address of the full flash window (`flash_base + flash_size == 4 GiB`).
    pub flash_base: U64<LE>,
    /// Byte length of the full flash window (nonzero, 4 KiB-aligned).
    pub flash_size: U64<LE>,
    /// `0` = plain (no slot layout), `1` = RO/A, `2` = RO/A/B.
    pub slot_count: U32<LE>,
    /// Flash offset of `SLOT_STATE_0` (0 when `slot_count == 0`).
    pub state_sector_0: U32<LE>,
    /// Flash offset of `SLOT_STATE_1` (0 when `slot_count == 0`).
    pub state_sector_1: U32<LE>,
    /// Flash offset of `RW_A` (0 when `slot_count == 0`).
    pub slot_a_offset: U32<LE>,
    /// Byte length of `RW_A` (0 when `slot_count == 0`).
    pub slot_a_size: U32<LE>,
    /// Flash offset of `RW_B` (0 unless `slot_count == 2`).
    pub slot_b_offset: U32<LE>,
    /// Byte length of `RW_B` (0 unless `slot_count == 2`).
    pub slot_b_size: U32<LE>,
    /// Byte length of the reserved prolog RAM span starting at `tables_base`.
    pub prolog_ram_size: U32<LE>,
}

const _: () = {
    assert!(PROLOG_CONFIG_SIZE == 112);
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
    assert!(core::mem::offset_of!(PrologConfig, state_sector_0) == 0x54);
    assert!(core::mem::offset_of!(PrologConfig, state_sector_1) == 0x58);
    assert!(core::mem::offset_of!(PrologConfig, slot_a_offset) == 0x5c);
    assert!(core::mem::offset_of!(PrologConfig, slot_a_size) == 0x60);
    assert!(core::mem::offset_of!(PrologConfig, slot_b_offset) == 0x64);
    assert!(core::mem::offset_of!(PrologConfig, slot_b_size) == 0x68);
    assert!(core::mem::offset_of!(PrologConfig, prolog_ram_size) == 0x6c);
};

impl PrologConfig {
    /// Check that the block carries [`PROLOG_CONFIG_MAGIC`], a supported
    /// [`PROLOG_CONFIG_VERSION`], zero reserved bits, and coherent bounds.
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
        let state_sector_0 = self.state_sector_0.get();
        let state_sector_1 = self.state_sector_1.get();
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
        let slots_ok = match slot_count {
            0 => {
                state_sector_0 == 0
                    && state_sector_1 == 0
                    && slot_a_offset == 0
                    && slot_a_size == 0
                    && slot_b_offset == 0
                    && slot_b_size == 0
            }
            1 => slot_a_size != 0 && slot_b_offset == 0 && slot_b_size == 0,
            2 => slot_a_size != 0 && slot_b_size == slot_a_size,
            _ => false,
        };
        u64::from_ne_bytes(self.magic) == u64::from_ne_bytes(PROLOG_CONFIG_MAGIC)
            && self.version.get() == PROLOG_CONFIG_VERSION
            && self.rom_tables.get().is_multiple_of(4096)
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
            && prolog_ram_size.is_multiple_of(4096)
            && prolog_ram_size >= self.ram_min_size()
            && prolog_ram_end <= (1u64 << 32)
            && slots_ok
    }

    /// The least prolog RAM of this kind of prolog.
    #[must_use]
    pub const fn ram_min_size(&self) -> u64 {
        if self.rom_tables.get() == 0 {
            PROLOG_RAM_MIN_SIZE
        } else {
            ROM_TABLES_RAM_SIZE
        }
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

    /// Physical address of the 4-page slot `XipAliasTables` buffer in reserved
    /// prolog RAM.
    #[must_use]
    pub const fn slot_alias_tables_addr(&self) -> u64 {
        self.tables_base.get()
            + if self.rom_tables.get() == 0 {
                SLOT_ALIAS_TABLES_OFFSET
            } else {
                0
            }
    }

    /// Physical address of the RO-to-slot handoff page in reserved prolog RAM.
    #[must_use]
    pub const fn handoff_addr(&self) -> u64 {
        self.tables_base.get()
            + if self.rom_tables.get() == 0 {
                HANDOFF_OFFSET
            } else {
                ROM_TABLES_HANDOFF_OFFSET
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
        ptr >= base && end <= base + HANDOFF_SIZE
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
            state_sector_0: U32::new(0),
            state_sector_1: U32::new(0),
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
