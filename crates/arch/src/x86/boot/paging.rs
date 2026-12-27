//! Identity page tables built in Rust: the map every platform installs in
//! its memory phase, before APs start and before the payload.
//!
//! The entry tables (ROM tables or ones the reset path generates) cover too
//! little, and ROM tables cost a flash read per page walk. An application
//! processor started with INIT+SIPI begins with no cache configured,
//! inherits the BSP's CR3, and needs DRAM-backed tables.
//!
//! [`IdentityTables`] always maps the low 4 GiB plus the spans it is given
//! (RAM, PCI memory BARs), with 1 GiB leaves when the CPU has them (PDPE1GB)
//! and 2 MiB leaves otherwise. PTEs request write-back uniformly; MTRRs stay
//! the source of truth for RAM versus MMIO cacheability.

/// The worst case for the low 4 GiB alone: PML4, PDPT and four page
/// directories of 2 MiB leaves. A fixed buffer of this size suffices for
/// [`IdentityTables::build_in`] without extra spans.
pub const TABLE_BYTES: usize = 6 * 4096;

use fstart_core::services::ServiceError;
pub use x86_64_crate::structures::paging::PageTable;
use x86_64_crate::structures::paging::{
    FrameAllocator, Mapper, OffsetPageTable, Page, PageSize, PageTableFlags, PhysFrame, Size1GiB,
    Size2MiB, Size4KiB, Translate, mapper::MapToError,
};
use x86_64_crate::{PhysAddr, VirtAddr};

/// Pages are present and writable; leaf entries map 1 GiB or 2 MiB directly.
const TABLE_FLAGS: PageTableFlags = PageTableFlags::PRESENT.union(PageTableFlags::WRITABLE);
/// Directory flags for an XIP alias hierarchy: present, writable, user-accessible.
const XIP_DIR_FLAGS: PageTableFlags = PageTableFlags::PRESENT
    .union(PageTableFlags::WRITABLE)
    .union(PageTableFlags::USER_ACCESSIBLE);
/// Read-only 4 KiB PTE flags for an XIP alias leaf (`WRITABLE` clear).
const XIP_PTE_RO_FLAGS: PageTableFlags =
    PageTableFlags::PRESENT.union(PageTableFlags::USER_ACCESSIBLE);

/// Whether the CPU maps 1 GiB pages (CPUID 8000_0001h EDX bit 26).
pub fn gib_pages() -> bool {
    crate::x86::cpuid(0x8000_0000).0 >= 0x8000_0001
        && crate::x86::cpuid(0x8000_0001).3 & (1 << 26) != 0
}

/// The page-table frames that map the low 4 GiB plus `spans`: the PML4, a
/// PDPT per 512 GiB and, without 1 GiB leaves, a page directory per GiB.
/// Spans that overlap each other above 4 GiB are counted twice.
pub fn frames_needed(gib: bool, spans: &[(u64, u64)]) -> usize {
    let tables = |shift: u32| {
        let low = (u64::from(u32::MAX)) >> shift;
        let above: u64 = spans
            .iter()
            .filter(|(_, size)| *size != 0)
            .map(|&(base, size)| {
                let first = (base >> shift).max(low + 1);
                let last = base.saturating_add(size - 1) >> shift;
                (last + 1).saturating_sub(first)
            })
            .sum();
        low + 1 + above
    };
    let directories = if gib { 0 } else { tables(30) };
    usize::try_from(1 + tables(39) + directories).unwrap_or(usize::MAX)
}

/// An identity map in a run of 4 KiB frames, owned until installation. The
/// first frame is the PML4. Dropping an uninstalled map leaves the CPU's page
/// tables alone.
pub struct IdentityTables {
    base: u64,
    used: usize,
    capacity: usize,
}

// SAFETY: each frame is a distinct, aligned, zeroed PageTable of the run.
// Firmware memory is identity mapped, so its pointer is its physical address.
unsafe impl FrameAllocator<Size4KiB> for IdentityTables {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        if self.used == self.capacity {
            return None;
        }
        let address = self.base + (self.used * 4096) as u64;
        self.used += 1;
        // SAFETY: an unused, aligned page of the run.
        unsafe { (address as *mut PageTable).write(PageTable::new()) };
        PhysFrame::from_start_address(PhysAddr::try_new(address).ok()?).ok()
    }
}

impl IdentityTables {
    /// Map the low 4 GiB plus `spans` (base, size) with frames from the heap.
    ///
    /// # Safety
    ///
    /// The heap must be identity-mapped DRAM that stays reserved from the
    /// payload until it replaces CR3 (including S3). The spans must be valid
    /// platform physical addresses.
    #[cfg(feature = "alloc")]
    pub unsafe fn build(spans: impl IntoIterator<Item = (u64, u64)>) -> Result<Self, ServiceError> {
        extern crate alloc;
        let spans: alloc::vec::Vec<_> = spans.into_iter().collect();
        let gib = gib_pages();
        let frames = alloc::boxed::Box::<[PageTable]>::new_uninit_slice(frames_needed(gib, &spans));
        let size = core::mem::size_of_val(&*frames);
        // Never freed: the tables outlive the stage, like the heap itself.
        let base = alloc::boxed::Box::leak(frames).as_mut_ptr() as u64;
        Self::map(base, size, gib, spans)
    }

    /// Map the low 4 GiB plus `spans` with frames from the buffer at `base`
    /// of `size` bytes; fails if they run out ([`TABLE_BYTES`] always
    /// suffices without spans).
    ///
    /// # Safety
    ///
    /// The buffer must be 4 KiB aligned, identity mapped, writable, unused,
    /// and stay reserved until the payload replaces CR3.
    pub unsafe fn build_in(
        base: u64,
        size: usize,
        spans: impl IntoIterator<Item = (u64, u64)>,
    ) -> Result<Self, ServiceError> {
        if !base.is_multiple_of(4096) {
            return Err(ServiceError::InvalidParam);
        }
        Self::map(base, size, gib_pages(), spans)
    }

    fn map(
        base: u64,
        size: usize,
        gib: bool,
        spans: impl IntoIterator<Item = (u64, u64)>,
    ) -> Result<Self, ServiceError> {
        let mut tables = Self {
            base,
            used: 0,
            capacity: size / 4096,
        };
        tables.allocate_frame().ok_or(ServiceError::HardwareError)?;
        // SAFETY: the root is a new zeroed page of the run; frame allocation
        // never moves it or aliases its entries.
        let mut mapper =
            unsafe { OffsetPageTable::new(&mut *(base as *mut PageTable), VirtAddr::zero()) };
        for (base, size) in core::iter::once((0, 1u64 << 32)).chain(spans) {
            if gib {
                map_span::<Size1GiB>(&mut mapper, &mut tables, base, size)?;
            } else {
                map_span::<Size2MiB>(&mut mapper, &mut tables, base, size)?;
            }
        }
        Ok(tables)
    }

    /// Load the map into CR3, after writing its frames back to DRAM.
    ///
    /// # Safety
    ///
    /// Called on the BSP before AP startup, with every live instruction,
    /// stack, table and data address identity mapped. The frames must stay
    /// reserved until the payload replaces CR3 (including S3).
    pub unsafe fn install(self) -> u64 {
        // APs walk the tables with caching disabled at first: publish them.
        // SAFETY: the used part of the run.
        unsafe { crate::x86::writeback_cache_range(self.base as *const u8, self.used * 4096) };
        load_cr3(self.base);
        self.base
    }

    /// Preserve an active above-4 GiB XIP alias entry (`pdpt[idx]`) from
    /// `current_cr3` so installing these identity tables does not unmap a
    /// running XIP-aliased stage.
    ///
    /// Fails if `alias_vaddr` is outside `[4 GiB, 512 GiB)`, if the source
    /// `pdpt[idx]` entry is absent, or if these identity tables already map
    /// `pdpt[idx]` (e.g. a RAM or 64-bit PCI BAR collision).
    ///
    /// # Safety
    /// `current_cr3` must point to live identity-mapped page tables whose
    /// `pdpt[idx]` subtree remains reserved for as long as these tables are
    /// installed.
    pub unsafe fn preserve_xip_alias(
        &mut self,
        current_cr3: u64,
        alias_vaddr: u64,
    ) -> Result<(), ServiceError> {
        let alias = VirtAddr::try_new(alias_vaddr).map_err(|_| ServiceError::InvalidParam)?;
        // The identity map and the alias share PML4 entry 0 (the low 512 GiB).
        if alias_vaddr < 1 << 32 || u16::from(alias.p4_index()) != 0 {
            return Err(ServiceError::InvalidParam);
        }
        let index = alias.p3_index();
        // Copy the entry out before borrowing these tables: the two roots may
        // share a PDPT.
        // SAFETY: the caller's live tables are identity mapped.
        let entry =
            unsafe { low_pdpt(current_cr3) }.ok_or(ServiceError::InvalidParam)?[index].clone();
        // SAFETY: these tables are identity mapped and `self` owns them.
        let own = unsafe { low_pdpt(self.base) }.ok_or(ServiceError::InvalidParam)?;
        if !entry.flags().contains(PageTableFlags::PRESENT) || !own[index].is_unused() {
            return Err(ServiceError::InvalidParam);
        }
        own[index] = entry;
        Ok(())
    }
}

/// Identity map `[base, base + size)` with `S` leaves.
fn map_span<S: PageSize>(
    mapper: &mut OffsetPageTable<'_>,
    frames: &mut IdentityTables,
    base: u64,
    size: u64,
) -> Result<(), ServiceError>
where
    for<'a> OffsetPageTable<'a>: Mapper<S>,
{
    if size == 0 {
        return Ok(());
    }
    let last = base
        .checked_add(size - 1)
        .ok_or(ServiceError::InvalidParam)?;
    let start = PhysFrame::<S>::containing_address(
        PhysAddr::try_new(base).map_err(|_| ServiceError::InvalidParam)?,
    );
    let end = PhysFrame::<S>::containing_address(
        PhysAddr::try_new(last).map_err(|_| ServiceError::InvalidParam)?,
    );
    for frame in PhysFrame::range_inclusive(start, end) {
        let address = VirtAddr::try_new(frame.start_address().as_u64())
            .map_err(|_| ServiceError::InvalidParam)?;
        let page =
            Page::<S>::from_start_address(address).map_err(|_| ServiceError::InvalidParam)?;
        // SAFETY: this disconnected table maps each frame to itself; no
        // active address space or live Rust reference changes.
        match unsafe { mapper.map_to(page, frame, TABLE_FLAGS, frames) } {
            Ok(flush) => flush.ignore(), // This CR3 is not active yet.
            Err(MapToError::PageAlreadyMapped(existing)) if existing == frame => {}
            Err(_) => return Err(ServiceError::HardwareError),
        }
    }
    Ok(())
}

/// A PML4, one PDPT and four page directories: the entry tables' shape (the
/// low 4 GiB in 2 MiB or 1 GiB leaves).
#[repr(C, align(4096))]
pub struct EntryTables(pub [[u64; 512]; 6]);

impl EntryTables {
    pub const fn new() -> Self {
        Self([[0; 512]; 6])
    }
}

impl Default for EntryTables {
    fn default() -> Self {
        Self::new()
    }
}

/// Copy the live entry tables (ROM tables or ones the reset path built) into
/// `tables` and return the new CR3, for a stage that must stop page walks
/// into the flash it is about to program. `None`, with CR3 untouched, when
/// the live tables have another shape.
///
/// # Safety
/// `tables` is identity mapped and stays reserved while CR3 points at it.
pub unsafe fn copy_entry_tables(tables: &mut EntryTables) -> Option<u64> {
    const PRESENT: u64 = 1;
    const LEAF: u64 = 1 << 7;
    const ADDRESS: u64 = 0x000f_ffff_ffff_f000;
    let cr3: u64;
    // SAFETY: reading CR3 has no side effects.
    unsafe {
        core::arch::asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack, preserves_flags));
    }
    let copy = |table: &mut [u64; 512], entry: u64| {
        // SAFETY: a present entry of the live, identity-mapped tables.
        unsafe {
            core::ptr::copy_nonoverlapping((entry & ADDRESS) as *const [u64; 512], table, 1);
        }
        (table.as_ptr() as u64) | (entry & !ADDRESS)
    };
    let [pml4, pdpt, directories @ ..] = &mut tables.0;
    let root = copy(pml4, cr3);
    // Only PML4[0] maps, and only the low 4 GiB below it.
    if pml4[0] & PRESENT == 0 || pml4[1..].iter().any(|entry| entry & PRESENT != 0) {
        return None;
    }
    pml4[0] = copy(pdpt, pml4[0]);
    if pdpt[4..].iter().any(|entry| entry & PRESENT != 0) {
        return None;
    }
    for (entry, directory) in pdpt[..4].iter_mut().zip(directories) {
        if *entry & PRESENT != 0 && *entry & LEAF == 0 {
            *entry = copy(directory, *entry);
        }
    }
    Some(root)
}

/// Read CR3.
#[inline]
pub fn read_cr3() -> u64 {
    let value: u64;
    // SAFETY: reading CR3 has no side effects.
    unsafe {
        core::arch::asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// Load CR3.
#[inline]
pub fn load_cr3(value: u64) {
    // SAFETY: writing CR3 is side-effect free apart from switching the address
    // space and flushing non-global TLB entries; callers guarantee the new tables
    // map the currently executing code.
    unsafe {
        core::arch::asm!("mov cr3, {0}", in(reg) value, options(nostack, preserves_flags));
    }
}

/// The page-directory-pointer table behind PML4 entry 0 of the tables `cr3`
/// names, if that entry is present.
///
/// # Safety
/// `cr3` names live, identity-mapped page tables, and no other reference to
/// that table is alive while the returned one is.
unsafe fn low_pdpt<'a>(cr3: u64) -> Option<&'a mut PageTable> {
    let root = PhysFrame::<Size4KiB>::containing_address(PhysAddr::try_new(cr3).ok()?);
    // SAFETY: the caller's tables are identity mapped.
    let pml4 = unsafe { &*(root.start_address().as_u64() as *const PageTable) };
    let entry = &pml4[0];
    entry
        .flags()
        .contains(PageTableFlags::PRESENT)
        // SAFETY: a present PML4 entry of live tables names a PDPT frame.
        .then(|| unsafe { &mut *(entry.addr().as_u64() as *mut PageTable) })
}

/// Page tables mapping one 2 MiB-aligned virtual alias in `[4 GiB, 512 GiB)`
/// read-only to a 4 KiB-aligned physical flash range while reusing the live
/// tables' low-4 GiB identity directories (`PDPT[0..4]`).
#[repr(C, align(4096))]
pub struct XipAliasTables {
    pml4: PageTable,
    pdpt: PageTable,
    pd_alias: PageTable,
    pt_alias: PageTable,
}

const _: () = assert!(core::mem::size_of::<XipAliasTables>() == 4 * 4096);

impl XipAliasTables {
    /// Zeroed tables ready for [`Self::build_from_cr3`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            pml4: PageTable::new(),
            pdpt: PageTable::new(),
            pd_alias: PageTable::new(),
            pt_alias: PageTable::new(),
        }
    }

    /// Populate `self` to keep the low-4 GiB identity map from `current_cr3`
    /// and map `[alias_vaddr .. alias_vaddr + round_up_4k(size))` read-only to
    /// `[phys_base .. phys_base + round_up_4k(size))`. Returns the physical
    /// address of `self.pml4` for CR3.
    ///
    /// # Safety
    /// - `self` and the tables named by `current_cr3` must be identity-mapped,
    ///   with `self` disjoint from `current_cr3`'s active tables.
    /// - The low-4 GiB directory frames referenced by `current_cr3`'s
    ///   `PDPT[0..4]` and `self` must stay reserved for as long as the returned
    ///   CR3 (or any table inheriting its alias via
    ///   [`IdentityTables::preserve_xip_alias`]) is active.
    pub unsafe fn build_from_cr3(
        &mut self,
        current_cr3: u64,
        alias_vaddr: u64,
        phys_base: u64,
        size: u64,
    ) -> Result<u64, ServiceError> {
        let alias = VirtAddr::try_new(alias_vaddr).map_err(|_| ServiceError::InvalidParam)?;
        if alias_vaddr < 1 << 32
            || u16::from(alias.p4_index()) != 0
            || !alias_vaddr.is_multiple_of(Size2MiB::SIZE)
            || !phys_base.is_multiple_of(Size4KiB::SIZE)
            || size == 0
            || size > Size2MiB::SIZE
        {
            return Err(ServiceError::InvalidParam);
        }
        let pages = size.div_ceil(Size4KiB::SIZE) as usize;
        let mapped_bytes = (pages as u64) * Size4KiB::SIZE;
        let last_phys = phys_base
            .checked_add(mapped_bytes - 1)
            .ok_or(ServiceError::InvalidParam)?;
        PhysAddr::try_new(last_phys).map_err(|_| ServiceError::InvalidParam)?;

        // Copy the low-4 GiB PDPT entries out before building the new tables.
        // SAFETY: `current_cr3` names live identity-mapped tables disjoint from `self`.
        let src_pdpt = unsafe { low_pdpt(current_cr3) }.ok_or(ServiceError::InvalidParam)?;
        let mut low = [
            src_pdpt[0].clone(),
            src_pdpt[1].clone(),
            src_pdpt[2].clone(),
            src_pdpt[3].clone(),
        ];
        if !low
            .iter()
            .all(|entry| entry.flags().contains(PageTableFlags::PRESENT))
        {
            return Err(ServiceError::InvalidParam);
        }

        self.pml4.zero();
        self.pdpt.zero();
        self.pd_alias.zero();
        self.pt_alias.zero();

        let pml4_addr = PhysAddr::try_new((&raw const self.pml4) as u64)
            .map_err(|_| ServiceError::InvalidParam)?;
        let pdpt_addr = PhysAddr::try_new((&raw const self.pdpt) as u64)
            .map_err(|_| ServiceError::InvalidParam)?;
        let pd_alias_addr = PhysAddr::try_new((&raw const self.pd_alias) as u64)
            .map_err(|_| ServiceError::InvalidParam)?;
        let pt_alias_addr = PhysAddr::try_new((&raw const self.pt_alias) as u64)
            .map_err(|_| ServiceError::InvalidParam)?;

        for (dst, src) in self.pdpt.iter_mut().take(4).zip(low.iter_mut()) {
            *dst = src.clone();
        }
        self.pml4[0].set_addr(pdpt_addr, XIP_DIR_FLAGS);
        self.pdpt[alias.p3_index()].set_addr(pd_alias_addr, XIP_DIR_FLAGS);
        self.pd_alias[alias.p2_index()].set_addr(pt_alias_addr, XIP_DIR_FLAGS);

        for (i, entry) in self.pt_alias.iter_mut().take(pages).enumerate() {
            let frame = PhysAddr::try_new(phys_base + (i as u64) * Size4KiB::SIZE)
                .map_err(|_| ServiceError::InvalidParam)?;
            entry.set_addr(frame, XIP_PTE_RO_FLAGS);
        }

        Ok(pml4_addr.as_u64())
    }

    /// Map the GiB below 4 GiB, with the flash, the cache-as-RAM and the
    /// chipset's registers, through `directory` in place of the tables these
    /// were built from.
    pub fn map_top(&mut self, directory: &mut PageTable) -> Result<(), ServiceError> {
        const TOP: u64 = 3 << 30;
        directory.zero();
        for (entry, at) in directory
            .iter_mut()
            .zip((TOP..).step_by(Size2MiB::SIZE as usize))
        {
            entry.set_addr(PhysAddr::new(at), XIP_DIR_FLAGS | PageTableFlags::HUGE_PAGE);
        }
        let address = PhysAddr::try_new(core::ptr::from_ref(directory) as u64)
            .map_err(|_| ServiceError::InvalidParam)?;
        self.pdpt[3].set_addr(address, XIP_DIR_FLAGS);
        Ok(())
    }
}

impl Default for XipAliasTables {
    fn default() -> Self {
        Self::new()
    }
}

/// Translate `vaddr` through the live identity-mapped page tables at `cr3`.
///
/// # Safety
/// `cr3` must name live, identity-mapped page tables with no concurrent mutable
/// alias to its PML4.
pub unsafe fn translate_vaddr(cr3: u64, vaddr: u64) -> Option<u64> {
    let root = PhysFrame::<Size4KiB>::containing_address(PhysAddr::try_new(cr3).ok()?);
    let virt = VirtAddr::try_new(vaddr).ok()?;
    // SAFETY: caller guarantees `cr3` names live identity-mapped tables;
    // `translate_addr` only reads the hierarchy.
    let mapper = unsafe {
        OffsetPageTable::new(
            &mut *(root.start_address().as_u64() as *mut PageTable),
            VirtAddr::zero(),
        )
    };
    mapper.translate_addr(virt).map(PhysAddr::as_u64)
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::*;
    use x86_64_crate::structures::paging::Translate;
    extern crate std;

    /// A map in leaked host frames, sized like [`IdentityTables::build`].
    fn heap(gib: bool, spans: &[(u64, u64)]) -> Result<IdentityTables, ServiceError> {
        let frames = std::vec![PageTable::new(); frames_needed(gib, spans)].leak();
        let size = core::mem::size_of_val(frames);
        IdentityTables::map(frames.as_mut_ptr() as u64, size, gib, spans.iter().copied())
    }

    fn translate(tables: &mut IdentityTables, address: u64) -> Option<u64> {
        // SAFETY: host allocations have pointer-as-physical addressing for
        // the software walk; these tables are never installed.
        let mapper = unsafe {
            OffsetPageTable::new(&mut *(tables.base as *mut PageTable), VirtAddr::zero())
        };
        mapper
            .translate_addr(VirtAddr::new(address))
            .map(|a| a.as_u64())
    }

    #[test]
    fn final_map_covers_remapped_ram_and_high_pci_bars() {
        for gib in [false, true] {
            let mut tables = heap(
                gib,
                &[
                    (0x100_000000, 0x3c00_0000),
                    (0x200_000000, 0x1000_0000),
                    (0x100_000001, 0x1000), // Overlapping spans are harmless.
                ],
            )
            .unwrap();
            for address in [0, 0xfff_fffff, 0x1_3bc0_0000, 0x1_3bff_ffff, 0x200_000000] {
                assert_eq!(translate(&mut tables, address), Some(address), "{gib}");
            }
            assert_eq!(translate(&mut tables, 0x240_000000), None);
        }
        // 2 MiB leaves stop at the span; a 1 GiB leaf covers its gigabyte.
        assert_eq!(
            translate(
                &mut heap(false, &[(0x100_000000, 0x3c00_0000)]).unwrap(),
                0x1_3c00_0000
            ),
            None
        );
        assert_eq!(
            translate(
                &mut heap(true, &[(0x100_000000, 0x3c00_0000)]).unwrap(),
                0x1_3c00_0000
            ),
            Some(0x1_3c00_0000)
        );
    }

    #[test]
    fn low_4gib_uses_the_requested_leaf_size() {
        let tables = heap(true, &[]).unwrap();
        assert_eq!(tables.used, 2, "PML4 and one PDPT of 1 GiB leaves");
        let tables = heap(false, &[]).unwrap();
        assert_eq!(tables.used, 6, "PML4, PDPT and four 2 MiB directories");
        assert_eq!(tables.used * 4096, TABLE_BYTES);
        // Leaves map their own address, write-back (no PWT/PCD).
        let pdpt = unsafe { &*((tables.base + 4096) as *const PageTable) };
        let pd = unsafe { &*(pdpt[3].addr().as_u64() as *const PageTable) };
        assert_eq!(pd[511].addr().as_u64(), 0xffe0_0000);
        assert!(pd[511].flags().contains(PageTableFlags::HUGE_PAGE));
        assert!(
            !pd[511]
                .flags()
                .intersects(PageTableFlags::WRITE_THROUGH | PageTableFlags::NO_CACHE)
        );
    }

    #[test]
    fn heap_frames_match_what_disjoint_spans_need() {
        // Below 4 GiB, across a GiB boundary, and past the first 512 GiB.
        let spans = [
            (0x8000_0000, 0x1000),
            (0x1_3fe0_0000, 0x40_0000),
            (1 << 40, 1),
        ];
        for gib in [false, true] {
            let tables = heap(gib, &spans).unwrap();
            assert_eq!(tables.used, frames_needed(gib, &spans), "{gib}");
        }
    }

    #[test]
    fn fixed_buffer_fits_the_low_4gib_and_fails_cleanly_when_full() {
        #[repr(align(4096))]
        struct Storage([u8; TABLE_BYTES]);
        let mut storage = Storage([0xa5; TABLE_BYTES]);
        let base = storage.0.as_mut_ptr() as u64;
        for gib in [false, true] {
            let mut tables = IdentityTables::map(base, TABLE_BYTES, gib, []).unwrap();
            assert_eq!(tables.base, base);
            assert_eq!(translate(&mut tables, 0xffff_ffff), Some(0xffff_ffff));
        }
        // A span above 512 GiB needs another PDPT (and directory).
        assert!(IdentityTables::map(base, TABLE_BYTES, false, [(1 << 40, 0x1000)]).is_err());
    }

    #[test]
    fn final_map_rejects_overflowing_or_noncanonical_spans() {
        for span in [(u64::MAX, 2), (1 << 47, 1)] {
            assert!(heap(false, &[span]).is_err());
        }
    }

    #[test]
    fn an_alias_survives_into_new_tables_unless_its_slot_is_taken() {
        let alias = 0x7f_c000_0000u64;
        // Live tables that map the alias slot, and a BAR elsewhere.
        let live = heap(false, &[(alias, 0x20_0000)]).unwrap();
        let bar = 0x1_0000_0000u64;
        for gib in [false, true] {
            let mut new = heap(gib, &[(bar, 0x100_0000)]).unwrap();
            assert_eq!(translate(&mut new, alias), None);
            unsafe { new.preserve_xip_alias(live.base, alias) }.unwrap();
            assert_eq!(translate(&mut new, alias + 0x2000), Some(alias + 0x2000));
            assert_eq!(translate(&mut new, bar), Some(bar));
        }
        let mut taken = heap(false, &[(alias, 0x100_0000)]).unwrap();
        assert!(unsafe { taken.preserve_xip_alias(live.base, alias) }.is_err());
        let mut plain = heap(false, &[]).unwrap();
        assert!(unsafe { plain.preserve_xip_alias(plain.base, alias) }.is_err());
    }

    #[test]
    fn the_top_gib_moves_out_of_the_tables_an_alias_was_built_from() {
        let base = heap(false, &[]).unwrap();
        let (phys, alias) = (0xffd4_3000, fstart_core::prolog::CAR_ALIAS);
        let mut tables = std::boxed::Box::new(XipAliasTables::new());
        let mut top = std::boxed::Box::new(PageTable::new());
        // SAFETY: host tables that outlive the walks.
        let cr3 = unsafe { tables.build_from_cr3(base.base, alias, phys, 0x3_0000) }.unwrap();
        tables.map_top(&mut top).unwrap();
        let walk = |at| unsafe { translate_vaddr(cr3, at) };
        assert_eq!(walk(alias + 0x2_ffff), Some(phys + 0x2_ffff));
        for at in [0x2000, 0xfe00_5000, 0xfed0_1000, 0xffff_fff0] {
            assert_eq!(walk(at), Some(at));
        }
    }

    #[test]
    fn xip_alias_tables_map_alias_read_only_and_translate() {
        let base_tables = heap(false, &[]).unwrap();
        for alias in [0x1_0000_0000u64, 0x7f_c000_0000, 0x7f_ffe0_0000] {
            let alias_tables = std::boxed::Box::leak(std::boxed::Box::new(XipAliasTables::new()));
            let cr3 = unsafe {
                alias_tables.build_from_cr3(base_tables.base, alias, 0xff80_3000, 0x10_0123)
            }
            .unwrap();
            assert_eq!(unsafe { translate_vaddr(cr3, 0x10_0000) }, Some(0x10_0000));
            assert_eq!(unsafe { translate_vaddr(cr3, alias) }, Some(0xff80_3000));
            assert_eq!(
                unsafe { translate_vaddr(cr3, alias + 0x10_0122) },
                Some(0xff90_3122)
            );
            // Rounds up to full 4 KiB pages; the page after is unmapped.
            assert_eq!(unsafe { translate_vaddr(cr3, alias + 0x10_1000) }, None);
            assert!(
                !alias_tables.pt_alias[0]
                    .flags()
                    .contains(PageTableFlags::WRITABLE)
            );
            assert!(
                alias_tables.pt_alias[0]
                    .flags()
                    .contains(PageTableFlags::PRESENT)
            );

            // Preserve the alias into newly built IdentityTables (both leaf sizes).
            let bar = if alias == 0x1_0000_0000 {
                0x2_0000_0000
            } else {
                0x1_0000_0000
            };
            for gib in [false, true] {
                let mut id = heap(gib, &[(bar, 0x100_0000)]).unwrap();
                unsafe { id.preserve_xip_alias(cr3, alias) }.unwrap();
                assert_eq!(translate(&mut id, bar), Some(bar));
                assert_eq!(translate(&mut id, alias + 0x2000), Some(0xff80_5000));
            }
        }
        // Invalid alias/size combinations fail cleanly.
        let alias_tables = std::boxed::Box::leak(std::boxed::Box::new(XipAliasTables::new()));
        for (alias, phys, size) in [
            (0x8000_0000, 0xff80_3000, 0x1000),       // below 4 GiB
            (0x7f_c000_1000, 0xff80_3000, 0x1000),    // not 2 MiB-aligned
            (0x7f_c000_0000, 0xff80_3001, 0x1000),    // unaligned phys
            (0x7f_c000_0000, 0xff80_3000, 0),         // empty
            (0x7f_c000_0000, 0xff80_3000, 0x20_0001), // > 2 MiB
        ] {
            assert!(
                unsafe { alias_tables.build_from_cr3(base_tables.base, alias, phys, size) }
                    .is_err()
            );
        }
    }
}
