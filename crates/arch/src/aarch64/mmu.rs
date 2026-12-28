//! Identity translation for firmware stages at EL3 or EL2 (non-VHE).
//!
//! With its MMU off, an AArch64 core treats every data access as
//! Device-nGnRnE: exclusives (`LDAXR`/`STLXR`) and unaligned accesses fault,
//! and nothing is cached. A stage that needs Normal memory builds an
//! [`IdentityMap`] of the regions its platform describes, then enables it.
//! [`aarch64_paging`] lays the tables out in the pages of a [`TablePool`] the
//! caller owns; no heap is involved.
//!
//! The lifecycle is a typestate: [`IdentityMap::enable`] yields an
//! [`ActiveMmu`], and [`ActiveMmu::disable`] turns translation off, writes
//! the data caches back and returns the pool for the next map (for example
//! the EL2 map after BL31). Nothing disables translation on drop: a payload
//! that inherits the map just keeps its `ActiveMmu`.

use core::arch::{asm, global_asm};
use core::marker::PhantomData;
use core::mem::ManuallyDrop;
use core::ptr::NonNull;

use aarch64_cpu::asm::barrier;
use aarch64_cpu::registers::{
    CurrentEL, HCR_EL2, ID_AA64MMFR0_EL1, MAIR_EL2, SCTLR_EL2, SCTLR_EL3, TCR_EL2, TTBR0_EL2,
};
use aarch64_paging::descriptor::{El23Attributes, PhysicalAddress};
use aarch64_paging::mair::{Mair, MairAttribute, NormalMemory};
use aarch64_paging::paging::{Constraints, MemoryRegion, RootTable, Translation};
pub use aarch64_paging::paging::{El2, El3};
use heapless::Vec;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

/// One 4 KiB translation table of the EL2/EL3 regimes.
pub type PageTable = aarch64_paging::paging::PageTable<El23Attributes>;

/// Regions a map takes unless its type says otherwise.
pub const MAX_REGIONS: usize = 8;

const PAGE_SIZE: u64 = 4096;

/// Root table level of a 39-bit map: 512 GiB in 1 GiB entries.
pub const ROOT_39BIT: usize = 1;
/// Root table level of a 48-bit map: 256 TiB. A level 0 table has no block
/// entries, so every 512 GiB slot a region touches takes a level 1 table.
pub const ROOT_48BIT: usize = 0;

/// Address bits a map with its root at `root_level` spans: 9 per level above
/// the 4 KiB page.
const fn va_bits(root_level: usize) -> u64 {
    match root_level {
        ROOT_48BIT => 48,
        ROOT_39BIT => 39,
        _ => panic!("a root is a level 0 or level 1 table"),
    }
}

/// TCR_EL3 and the non-VHE TCR_EL2 have bits 31 and 23 RES1.
const TCR_RES1: u64 = (1 << 31) | (1 << 23);

/// Index 0 Device-nGnRnE, 1 Normal write-back, 2 Normal Non-cacheable; the
/// order [`MemoryType`] maps to.
const MAIR: Mair = Mair::EMPTY
    .with_attribute(0, MairAttribute::DEVICE_NGNRNE)
    .with_attribute(
        1,
        MairAttribute::normal(
            NormalMemory::WriteBackNonTransientReadWriteAllocate,
            NormalMemory::WriteBackNonTransientReadWriteAllocate,
        ),
    )
    .with_attribute(
        2,
        MairAttribute::normal(NormalMemory::NonCacheable, NormalMemory::NonCacheable),
    );

/// How a region's accesses behave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryType {
    /// Device-nGnRnE: MMIO.
    Device,
    /// Normal, inner and outer write-back: SRAM and DRAM.
    Normal,
    /// Normal, Non-cacheable: buffers a non-coherent DMA master reads.
    NonCacheable,
}

/// A physical range the map makes reachable at the same virtual address.
/// Later regions override earlier ones where they overlap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub base: u64,
    pub size: u64,
    pub memory: MemoryType,
    pub executable: bool,
}

impl Region {
    /// MMIO: Device-nGnRnE, never executable.
    pub const fn device(base: u64, size: u64) -> Self {
        Self {
            base,
            size,
            memory: MemoryType::Device,
            executable: false,
        }
    }

    /// SRAM or DRAM that code runs from: Normal write-back, executable.
    pub const fn normal(base: u64, size: u64) -> Self {
        Self {
            base,
            size,
            memory: MemoryType::Normal,
            executable: true,
        }
    }

    /// Memory a non-coherent DMA master shares with the CPU (a scanout
    /// buffer): Normal Non-cacheable, never executable.
    pub const fn non_cacheable(base: u64, size: u64) -> Self {
        Self {
            base,
            size,
            memory: MemoryType::NonCacheable,
            executable: false,
        }
    }

    /// The same range, never executable.
    #[must_use]
    pub const fn no_execute(self) -> Self {
        Self {
            executable: false,
            ..self
        }
    }

    const fn end(&self) -> Option<u64> {
        self.base.checked_add(self.size)
    }

    fn attributes(&self) -> El23Attributes {
        // AP[1] (USER_RES1) is RES1 in the single-VA-range EL2 and EL3 regimes.
        let common = El23Attributes::VALID | El23Attributes::ACCESSED | El23Attributes::USER_RES1;
        let memory = match self.memory {
            MemoryType::Device => El23Attributes::ATTRIBUTE_INDEX_0,
            MemoryType::Normal => {
                El23Attributes::ATTRIBUTE_INDEX_1 | El23Attributes::INNER_SHAREABLE
            }
            MemoryType::NonCacheable => {
                El23Attributes::ATTRIBUTE_INDEX_2 | El23Attributes::OUTER_SHAREABLE
            }
        };
        if self.executable {
            common | memory
        } else {
            common | memory | El23Attributes::XN
        }
    }
}

/// Why a map was not built or enabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ufmt::derive::uDebug)]
pub enum MmuError {
    /// A region is empty, not 4 KiB aligned, or beyond the VA or PA range.
    InvalidRegion,
    /// More regions than the map's type takes.
    TooManyRegions,
    /// The pool has fewer pages than the map needs.
    PoolTooSmall,
    /// The current exception level is not the map's translation regime.
    WrongExceptionLevel,
    /// Translation is already on at this exception level.
    AlreadyEnabled,
    /// A region added to an active map overlaps one already mapped.
    Overlap,
}

/// The 4 KiB pages a map's tables are taken from, in order.
pub struct TablePool<'a> {
    base: NonNull<PageTable>,
    capacity: usize,
    used: usize,
    _pages: PhantomData<&'a mut [PageTable]>,
}

impl<'a> TablePool<'a> {
    /// A pool of `pages`, which must be identity mapped.
    pub fn new(pages: &'a mut [PageTable]) -> Self {
        Self {
            capacity: pages.len(),
            base: NonNull::from(pages).cast(),
            used: 0,
            _pages: PhantomData,
        }
    }

    /// A pool of the `count` pages at `base`, for statics and for scratch
    /// memory the linker does not know about.
    ///
    /// # Safety
    ///
    /// The pages must be writable, identity mapped, and not used for
    /// anything else for `'a`. `base` must be 4 KiB aligned and non-null.
    pub unsafe fn from_raw(base: *mut PageTable, count: usize) -> Self {
        Self {
            // SAFETY: the caller passes a non-null address.
            base: unsafe { NonNull::new_unchecked(base) },
            capacity: count,
            used: 0,
            _pages: PhantomData,
        }
    }
}

impl Translation<El23Attributes> for TablePool<'_> {
    fn allocate_table(&mut self) -> (NonNull<PageTable>, PhysicalAddress) {
        // `IdentityMap::new` sized the pool for the map before mapping.
        assert!(self.used < self.capacity, "MMU table pool exhausted");
        // SAFETY: `used < capacity`, so the page is in the pool.
        let table = unsafe { self.base.add(self.used) };
        self.used += 1;
        // SAFETY: the page is the pool's and unused; zero is an empty table.
        unsafe { table.write_bytes(0, 1) };
        (table, PhysicalAddress(table.as_ptr() as usize))
    }

    unsafe fn deallocate_table(&mut self, _table: NonNull<PageTable>) {
        // Pages return to the pool as a whole, when the next map reuses it.
    }

    fn physical_to_virtual(&self, pa: PhysicalAddress) -> NonNull<PageTable> {
        NonNull::new(pa.0 as *mut PageTable).expect("MMU table at physical address 0")
    }
}

/// A translation regime the identity map runs in: EL3, or EL2 without VHE.
pub trait Regime:
    aarch64_paging::paging::TranslationRegime<Attributes = El23Attributes, VaRange = ()>
    + sealed::Sealed
{
    /// The regime value `aarch64_paging` wants.
    const REGIME: Self;

    /// Whether the core runs in this regime now.
    fn current() -> bool;

    /// `SCTLR_ELx.M`.
    fn translation_enabled() -> bool;

    /// Program MAIR, TCR and TTBR0, invalidate the regime's TLB and the
    /// I-cache, then set `SCTLR_ELx.{M,C,I}` and clear `A` and `WXN`.
    ///
    /// # Safety
    ///
    /// See [`IdentityMap::enable`].
    unsafe fn enable(mair: u64, tcr: u64, ttbr0: u64);

    /// Clear `SCTLR_ELx.{M,C}`, clean and invalidate every data cache by
    /// set/way, invalidate the I-cache.
    ///
    /// # Safety
    ///
    /// See [`ActiveMmu::disable`].
    unsafe fn disable();
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::El2 {}
    impl Sealed for super::El3 {}
}

// aarch64-cpu's SCTLR_EL3 has the `C` and `I` enum values inverted, so the
// fields are set with `SET` and `CLEAR` instead.
impl Regime for El3 {
    const REGIME: Self = El3;

    fn current() -> bool {
        CurrentEL.read(CurrentEL::EL) == 3
    }

    fn translation_enabled() -> bool {
        SCTLR_EL3.is_set(SCTLR_EL3::M)
    }

    unsafe fn enable(mair: u64, tcr: u64, ttbr0: u64) {
        el3::MAIR_EL3.set(mair);
        el3::TCR_EL3.set(tcr);
        el3::TTBR0_EL3.set(ttbr0);
        // SAFETY: translation is off; nothing depends on stale TLB entries.
        unsafe {
            asm!(
                "isb",
                "tlbi alle3",
                "dsb sy",
                "ic iallu",
                "dsb sy",
                "isb",
                options(nostack)
            )
        };
        SCTLR_EL3.modify(
            SCTLR_EL3::M::SET
                + SCTLR_EL3::C::SET
                + SCTLR_EL3::I::SET
                + SCTLR_EL3::A::CLEAR
                + SCTLR_EL3::WXN::CLEAR,
        );
        barrier::isb(barrier::SY);
    }

    unsafe fn disable() {
        // SAFETY: forwarded from the caller.
        unsafe { fstart_aarch64_mmu_off_el3() }
    }
}

impl Regime for El2 {
    const REGIME: Self = El2;

    /// EL2 without VHE: with `HCR_EL2.E2H` set, EL2 uses the EL2&0 regime.
    fn current() -> bool {
        CurrentEL.read(CurrentEL::EL) == 2 && !HCR_EL2.is_set(HCR_EL2::E2H)
    }

    fn translation_enabled() -> bool {
        SCTLR_EL2.is_set(SCTLR_EL2::M)
    }

    unsafe fn enable(mair: u64, tcr: u64, ttbr0: u64) {
        MAIR_EL2.set(mair);
        TCR_EL2.set(tcr);
        TTBR0_EL2.set(ttbr0);
        // SAFETY: translation is off; nothing depends on stale TLB entries.
        unsafe {
            asm!(
                "isb",
                "tlbi alle2",
                "dsb sy",
                "ic iallu",
                "dsb sy",
                "isb",
                options(nostack)
            )
        };
        SCTLR_EL2.modify(
            SCTLR_EL2::M::SET
                + SCTLR_EL2::C::SET
                + SCTLR_EL2::I::SET
                + SCTLR_EL2::A::CLEAR
                + SCTLR_EL2::WXN::CLEAR,
        );
        barrier::isb(barrier::SY);
    }

    unsafe fn disable() {
        // SAFETY: forwarded from the caller.
        unsafe { fstart_aarch64_mmu_off_el2() }
    }
}

/// What the data caches may hold when translation is turned on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caches {
    /// Straight out of reset: no line is live. Each is invalidated without
    /// being written back.
    Reset,
    /// Code that ran with caches on (an earlier stage, BL31) may have left
    /// lines behind. Each is cleaned, then invalidated.
    Inherited,
}

/// An identity map of up to `N` regions with its root table at level `ROOT`,
/// built and ready to enable in regime `R`.
pub struct IdentityMap<'a, R: Regime, const N: usize = MAX_REGIONS, const ROOT: usize = ROOT_39BIT>
{
    root: RootTable<R, TablePool<'a>>,
    regions: Vec<Region, N>,
}

impl<'a, R: Regime, const N: usize, const ROOT: usize> IdentityMap<'a, R, N, ROOT> {
    /// Map `regions`, in order, with tables from `pool`.
    pub fn new(mut pool: TablePool<'a>, regions: &[Region]) -> Result<Self, MmuError> {
        const { assert!(ROOT <= ROOT_39BIT, "a root is a level 0 or level 1 table") };
        if pool.capacity == 0 {
            return Err(MmuError::PoolTooSmall);
        }
        pool.used = 0;
        let mut map = Self {
            root: RootTable::new(pool, ROOT, R::REGIME),
            regions: Vec::new(),
        };
        for region in regions {
            map.map(*region)?;
        }
        Ok(map)
    }

    /// Check `region` and the pool's room for it, then write its entries.
    fn map(&mut self, region: Region) -> Result<(), MmuError> {
        let limit = 1u64 << pa_bits().min(va_bits(ROOT));
        let aligned = (region.base | region.size).is_multiple_of(PAGE_SIZE);
        if region.size == 0 || !aligned || !region.end().is_some_and(|end| end <= limit) {
            return Err(MmuError::InvalidRegion);
        }
        let mut regions = self.regions.clone();
        regions.push(region).map_err(|_| MmuError::TooManyRegions)?;
        if tables_needed::<N, ROOT>(&regions) > self.root.translation().capacity {
            return Err(MmuError::PoolTooSmall);
        }
        let start = region.base as usize;
        self.root
            .map_range(
                &MemoryRegion::new(start, start + region.size as usize),
                PhysicalAddress(start),
                region.attributes(),
                Constraints::NO_CONTIGUOUS_HINT,
            )
            .map_err(|_| MmuError::InvalidRegion)?;
        self.regions = regions;
        Ok(())
    }

    /// Turn translation on at the current exception level.
    ///
    /// # Safety
    ///
    /// The map must cover, with the attributes the code expects, everything
    /// touched from here on: code, data, stack and MMIO. The pool's pages
    /// must not be written while the map is active. Single core only.
    pub unsafe fn enable(self, caches: Caches) -> Result<ActiveMmu<'a, R, N, ROOT>, MmuError> {
        if !R::current() {
            return Err(MmuError::WrongExceptionLevel);
        }
        if R::translation_enabled() {
            return Err(MmuError::AlreadyEnabled);
        }
        // With SCTLR.C clear, the tables, data and stack went straight to
        // memory; no stale line may shadow them once the caches turn on.
        // SAFETY: leaf routines without stack use.
        unsafe {
            match caches {
                Caches::Reset => fstart_aarch64_dcache_invalidate_all(),
                Caches::Inherited => fstart_aarch64_dcache_clean_invalidate_all(),
            }
        }
        let tcr = TCR_EL2::T0SZ.val(64 - va_bits(ROOT))
            + TCR_EL2::IRGN0::WriteBack_ReadAlloc_WriteAlloc_Cacheable
            + TCR_EL2::ORGN0::WriteBack_ReadAlloc_WriteAlloc_Cacheable
            + TCR_EL2::SH0::Inner
            + TCR_EL2::TG0::KiB_4
            // 52-bit output addresses need FEAT_LPA descriptors.
            + TCR_EL2::PS.val(ID_AA64MMFR0_EL1.read(ID_AA64MMFR0_EL1::PARange).min(0b101));
        // SAFETY: forwarded from the caller.
        unsafe {
            R::enable(
                MAIR.0,
                tcr.value | TCR_RES1,
                self.root.to_physical().0 as u64,
            )
        };
        Ok(ActiveMmu { map: self })
    }

    fn into_pool(self) -> TablePool<'a> {
        let Self { root, .. } = self;
        let root = ManuallyDrop::new(root);
        // SAFETY: `root` is never used or dropped again, so the pool moves
        // out exactly once. Its tables are plain pages of the pool.
        unsafe { core::ptr::read(root.translation()) }
    }
}

/// An enabled [`IdentityMap`]. Translation stays on until [`Self::disable`].
#[must_use = "translation stays on; keep the map alive or disable it"]
pub struct ActiveMmu<'a, R: Regime, const N: usize = MAX_REGIONS, const ROOT: usize = ROOT_39BIT> {
    map: IdentityMap<'a, R, N, ROOT>,
}

impl<'a, R: Regime, const N: usize, const ROOT: usize> ActiveMmu<'a, R, N, ROOT> {
    /// Map `region` too, with translation on. It must not overlap a region
    /// already mapped: only invalid entries are then written, so no entry
    /// in use changes and no TLB entry goes stale.
    ///
    /// # Safety
    ///
    /// Code must not touch `region` until this returns.
    pub unsafe fn map(&mut self, region: Region) -> Result<(), MmuError> {
        // Mapped regions were checked; an overflowing `region` is caught in
        // `IdentityMap::map`.
        let overlaps = |r: &Region| {
            region.base < r.base + r.size && region.end().is_none_or(|end| r.base < end)
        };
        if self.map.regions.iter().any(overlaps) {
            return Err(MmuError::Overlap);
        }
        self.map.map(region)?;
        // The walker reads the tables through the caches; make the new
        // entries visible to it before the next access.
        barrier::dsb(barrier::ISH);
        barrier::isb(barrier::SY);
        Ok(())
    }

    /// Replace the map with `regions`, which may change how memory already
    /// mapped behaves: translation goes off, the tables are rebuilt in the
    /// same pool, and translation comes back on. On error, translation
    /// stays off.
    ///
    /// # Safety
    ///
    /// As [`Self::disable`] until this returns, then as
    /// [`IdentityMap::enable`] for `regions`.
    pub unsafe fn remap(self, regions: &[Region]) -> Result<Self, MmuError> {
        // SAFETY: forwarded from the caller.
        let pool = unsafe { self.disable() };
        // SAFETY: forwarded from the caller.
        unsafe { IdentityMap::new(pool, regions)?.enable(Caches::Inherited) }
    }

    /// Turn translation and the data cache off, write every dirty line back
    /// and return the pool, ready for the next map.
    ///
    /// # Safety
    ///
    /// Afterwards every data access is Device-nGnRnE: until a map is enabled
    /// again, code must not use exclusives or unaligned accesses. Single
    /// core only.
    pub unsafe fn disable(self) -> TablePool<'a> {
        // SAFETY: forwarded from the caller.
        unsafe { R::disable() };
        self.map.into_pool()
    }
}

/// Bits of physical address the core implements.
fn pa_bits() -> u64 {
    match ID_AA64MMFR0_EL1.read(ID_AA64MMFR0_EL1::PARange) {
        0 => 32,
        1 => 36,
        2 => 40,
        3 => 42,
        4 => 44,
        _ => 48,
    }
}

/// Tables `regions` need: the root, one level 1 table per 512 GiB slot a
/// region touches when the root is a level 0 table, and one table per
/// distinct 1 GiB (level 2) or 2 MiB (level 3) slot a region boundary falls
/// inside. Fully covered slots of those sizes are blocks of the level above.
fn tables_needed<const N: usize, const ROOT: usize>(regions: &Vec<Region, N>) -> usize {
    const LEVEL1_SHIFT: u32 = 39;
    const GIB_SHIFT: u32 = 30;
    const MIB2_SHIFT: u32 = 21;
    let slots = |r: &Region| r.base >> LEVEL1_SHIFT..=(r.base + r.size - 1) >> LEVEL1_SHIFT;
    let level1 = if ROOT == ROOT_48BIT {
        regions
            .iter()
            .enumerate()
            .map(|(i, region)| {
                slots(region)
                    .filter(|slot| !regions[..i].iter().any(|r| slots(r).contains(slot)))
                    .count()
            })
            .sum()
    } else {
        0
    };
    // Two boundaries per region, each inside at most one slot per level.
    let mut split = [[(0u32, 0u64); 4]; N];
    let split = split.as_flattened_mut();
    let mut count = 0;
    let boundaries = regions.iter().flat_map(|r| [r.base, r.base + r.size]);
    for boundary in boundaries {
        for shift in [GIB_SHIFT, MIB2_SHIFT] {
            let slot = (shift, boundary >> shift);
            if boundary & ((1 << shift) - 1) != 0 && !split[..count].contains(&slot) {
                split[count] = slot;
                count += 1;
            }
        }
    }
    1 + level1 + count
}

/// MAIR_EL3, TCR_EL3 and TTBR0_EL3, which aarch64-cpu lacks. Their layouts
/// are those of the non-VHE EL2 registers.
mod el3 {
    use super::{MAIR_EL2, TCR_EL2, TTBR0_EL2, asm};
    use tock_registers::interfaces::Writeable;

    macro_rules! el3_register {
        ($name:ident, $instance:ident, $sysreg:literal, $layout:ty) => {
            pub struct $name;

            impl Writeable for $name {
                type T = u64;
                type R = $layout;

                fn set(&self, value: u64) {
                    // SAFETY: an EL3 translation control register; the
                    // caller turns translation on only afterwards.
                    unsafe {
                        asm!(concat!("msr ", $sysreg, ", {}"), in(reg) value, options(nostack))
                    };
                }
            }

            pub const $instance: $name = $name;
        };
    }

    el3_register!(MairEl3, MAIR_EL3, "mair_el3", MAIR_EL2::Register);
    el3_register!(TcrEl3, TCR_EL3, "tcr_el3", TCR_EL2::Register);
    el3_register!(Ttbr0El3, TTBR0_EL3, "ttbr0_el3", TTBR0_EL2::Register);
}

unsafe extern "C" {
    fn fstart_aarch64_dcache_invalidate_all();
    fn fstart_aarch64_dcache_clean_invalidate_all();
    fn fstart_aarch64_mmu_off_el3();
    fn fstart_aarch64_mmu_off_el2();
}

// Data cache maintenance by set/way, levels 1 to LoC, as TF-A's
// `do_dcsw_op`: a `dsb sy` before each level completes the one before.
// CCSIDR_EL1 uses the FEAT_CCIDX layout when ID_AA64MMFR2_EL1.CCIDX is set.
//
// The routines are leaves without stack use, clobbering only x0-x12: the
// MMU-off ones must not touch memory between clearing SCTLR.C and writing
// the caches back, or a stack spill would land in memory behind a dirty line.
global_asm!(
    r#"
    .macro fstart_dcache_set_way op
    mrs x0, clidr_el1
    ubfx x3, x0, #24, #3        // LoC
    lsl x3, x3, #1              // LoC * 2, the CSSELR level encoding
    cbz x3, 5f
    mrs x8, id_aa64mmfr2_el1
    ubfx x8, x8, #20, #4        // CCIDX
    mov x10, #0                 // level * 2
1:
    add x2, x10, x10, lsr #1    // level * 3
    lsr x1, x0, x2
    and x1, x1, #7              // Ctype of this level
    cmp x1, #2
    b.lt 4f                     // no data or unified cache
    msr csselr_el1, x10
    isb
    mrs x1, ccsidr_el1
    and x2, x1, #7
    add x2, x2, #4              // log2(line bytes)
    cbnz x8, 6f
    ubfx x4, x1, #3, #10        // ways - 1
    ubfx x7, x1, #13, #15       // sets - 1
    b 7f
6:
    ubfx x4, x1, #3, #21
    ubfx x7, x1, #32, #24
7:
    clz w5, w4                  // way shift
    dsb sy                      // complete the previous level
2:
    mov x9, x4
3:
    lsl x11, x9, x5
    orr x11, x10, x11
    lsl x12, x7, x2
    orr x11, x11, x12
    dc \op, x11
    subs x9, x9, #1
    b.ge 3b
    subs x7, x7, #1
    b.ge 2b
4:
    add x10, x10, #2
    cmp x3, x10
    b.gt 1b
5:
    msr csselr_el1, xzr
    dsb sy
    isb
    .endm

    .macro fstart_mmu_off el
    mrs x0, sctlr_\el
    bic x0, x0, #(1 << 0)       // M
    bic x0, x0, #(1 << 2)       // C
    msr sctlr_\el, x0
    isb
    fstart_dcache_set_way cisw
    ic iallu
    dsb sy
    isb
    ret
    .endm

    .section .text.fstart_aarch64_cache, "ax"
    .balign 4

    .global fstart_aarch64_dcache_invalidate_all
    .type fstart_aarch64_dcache_invalidate_all, @function
fstart_aarch64_dcache_invalidate_all:
    fstart_dcache_set_way isw
    ret

    .global fstart_aarch64_dcache_clean_invalidate_all
    .type fstart_aarch64_dcache_clean_invalidate_all, @function
fstart_aarch64_dcache_clean_invalidate_all:
    fstart_dcache_set_way cisw
    ret

    .global fstart_aarch64_mmu_off_el3
    .type fstart_aarch64_mmu_off_el3, @function
fstart_aarch64_mmu_off_el3:
    fstart_mmu_off el3

    .global fstart_aarch64_mmu_off_el2
    .type fstart_aarch64_mmu_off_el2, @function
fstart_aarch64_mmu_off_el2:
    fstart_mmu_off el2
"#
);
