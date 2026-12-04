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
use x86_64_crate::structures::paging::{
    FrameAllocator, Mapper, OffsetPageTable, Page, PageSize, PageTable, PageTableFlags, PhysFrame,
    Size1GiB, Size2MiB, Size4KiB, mapper::MapToError,
};
use x86_64_crate::{PhysAddr, VirtAddr};

/// Pages are present and writable; leaf entries map 1 GiB or 2 MiB directly.
const TABLE_FLAGS: PageTableFlags = PageTableFlags::PRESENT.union(PageTableFlags::WRITABLE);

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

/// Enable `CR0.WP`, reload `CR3` to flush any cached TLB entries for newly
/// populated PTEs, and jump to `entry` with `handoff_ptr` in `%rdi` without
/// touching the stack.
///
/// Setting `CR0.WP` (bit 16) forces Ring 0 to enforce the read-only PTEs on
/// `XipAliasTables`, the CAR `ActiveSlotHandoff` page, and the aliased
/// `romstage` window.
///
/// # Safety
/// Both the currently executing instruction stream and `entry` must be validly
/// mapped by the active CR3.
pub unsafe fn enable_wp_and_jump(entry: u64, handoff_ptr: u64) -> ! {
    // SAFETY: caller upholds that current code and `entry` are mapped in CR3.
    unsafe {
        core::arch::asm!(
            "mov rax, cr0",
            "or rax, 0x10000", // CR0.WP: enforce read-only PTEs in Ring 0
            "mov cr0, rax",
            "mov rax, cr3",
            "mov cr3, rax", // flush non-global TLB entries for pt_alias
            "jmp rsi",
            in("rdi") handoff_ptr,
            in("rsi") entry,
            options(noreturn, nostack),
        );
    }
}

/// Optional 4 KiB CAR protection inside the 4th GiB identity map: marks the
/// reserved CAR prefix (`XipAliasTables` + `ActiveSlotHandoff`) read-only and
/// leaves a not-present guard page immediately below writable CAR stack/data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CarProtection {
    /// Start of the read-only CAR prefix (4 KiB-aligned, in `0xc000_0000..4 GiB`).
    pub ro_base: u64,
    /// Size of the read-only CAR prefix in bytes (non-zero, 4 KiB-aligned).
    pub ro_size: u64,
    /// Address of the single 4 KiB not-present guard page (4 KiB-aligned,
    /// in the same 2 MiB window as `ro_base`).
    pub guard_page: u64,
}

/// 24 KiB (6 x 4 KiB pages) of CAR-resident page tables that preserve the low
/// 4 GiB identity map while:
/// - splitting the 2 MiB page containing CAR into 4 KiB PTEs to make the
///   reserved CAR prefix read-only and install a not-present guard page,
/// - aliasing one 2 MiB-aligned virtual window above 4 GiB (`pdpt[4..512]`) to
///   an arbitrary 4 KiB-aligned physical flash range (read-only, Accessed preset).
#[repr(C, align(4096))]
pub struct XipAliasTables {
    pub pml4: [u64; 512],
    pub pdpt: [u64; 512],
    pub pd_alias: [u64; 512],
    pub pt_alias: [u64; 512],
    pub pd3: [u64; 512],
    pub pt_car: [u64; 512],
}

const _: () = assert!(core::mem::size_of::<XipAliasTables>() == 6 * 4096);

impl XipAliasTables {
    pub const fn new() -> Self {
        Self {
            pml4: [0; 512],
            pdpt: [0; 512],
            pd_alias: [0; 512],
            pt_alias: [0; 512],
            pd3: [0; 512],
            pt_car: [0; 512],
        }
    }

    /// Zero-initialize `XipAliasTables` in place at `ptr` without staging a
    /// 24 KiB temporary on the CAR stack.
    ///
    /// # Safety
    /// `ptr` must be 4 KiB-aligned and point to 24 KiB of exclusively owned,
    /// writable CAR memory.
    pub unsafe fn init_zero<'a>(ptr: *mut Self) -> &'a mut Self {
        // SAFETY: caller guarantees exclusive, aligned, writable 24 KiB buffer.
        unsafe {
            core::ptr::write_bytes(ptr.cast::<u8>(), 0, core::mem::size_of::<Self>());
            &mut *ptr
        }
    }
}

impl Default for XipAliasTables {
    fn default() -> Self {
        Self::new()
    }
}

const XIP_ADDR_MASK: u64 = 0x000f_ffff_ffff_f000;
const XIP_WINDOW_MAX: u64 = 0x20_0000; // 2 MiB (one PT)
const XIP_GIB_4: u64 = 0x1_0000_0000;
const XIP_GIB_512: u64 = 0x80_0000_0000;

/// Directories: P | RW | US | A — preset Accessed so CPU never writes PTE.
const XIP_DIR_FLAGS: u64 = PageTableFlags::PRESENT
    .union(PageTableFlags::WRITABLE)
    .union(PageTableFlags::USER_ACCESSIBLE)
    .union(PageTableFlags::ACCESSED)
    .bits();
/// 2 MiB identity leaf fallback (when base_cr3 used 1 GiB leaves): P | RW | US | PS | A | D.
const XIP_LEAF_2M_FLAGS: u64 = PageTableFlags::PRESENT
    .union(PageTableFlags::WRITABLE)
    .union(PageTableFlags::USER_ACCESSIBLE)
    .union(PageTableFlags::HUGE_PAGE)
    .union(PageTableFlags::ACCESSED)
    .union(PageTableFlags::DIRTY)
    .bits();
/// 4 KiB read-only leaf: P | US | A — read-only, Accessed preset.
const XIP_PTE_RO_FLAGS: u64 = PageTableFlags::PRESENT
    .union(PageTableFlags::USER_ACCESSIBLE)
    .union(PageTableFlags::ACCESSED)
    .bits();
/// 4 KiB read-write identity leaf: P | RW | US | A | D.
const XIP_PTE_RW_FLAGS: u64 = PageTableFlags::PRESENT
    .union(PageTableFlags::WRITABLE)
    .union(PageTableFlags::USER_ACCESSIBLE)
    .union(PageTableFlags::ACCESSED)
    .union(PageTableFlags::DIRTY)
    .bits();

/// Initialize CAR-resident page tables in `tables` derived from `base_cr3`
/// with optional 4 KiB CAR prefix + not-present guard page protection.
///
/// Called at RO entry so RO switches CR3 into CAR immediately: RO's own stack
/// is guarded by the not-present guard page and flash journal writes never
/// trigger page-table walks against the busy SPI chip. Call [`map_xip_alias`]
/// later once the active RW slot is selected.
///
/// Returns the physical/virtual CR3 value (`tables.pml4.as_ptr() as u64`).
///
/// # Safety
/// - `base_cr3` must point to valid, readable identity-mapped 4-level page
///   tables covering the low 4 GiB.
/// - `tables` must be identity-mapped (e.g. in CAR) and remain live until CR3
///   is switched back away from it (before CAR teardown).
pub unsafe fn init_ro_car_tables(
    tables: &mut XipAliasTables,
    base_cr3: u64,
    car_prot: Option<CarProtection>,
) -> Result<u64, ServiceError> {
    let present = PageTableFlags::PRESENT.bits();
    let leaf = PageTableFlags::HUGE_PAGE.bits();

    let pml4_src_addr = base_cr3 & XIP_ADDR_MASK;
    if pml4_src_addr == 0 {
        return Err(ServiceError::InvalidParam);
    }
    // SAFETY: caller guarantees `base_cr3` points to valid identity-mapped tables.
    let src_pml4 = unsafe { &*(pml4_src_addr as *const [u64; 512]) };
    if src_pml4[0] & present == 0 {
        return Err(ServiceError::InvalidParam);
    }
    let pdpt_src_addr = src_pml4[0] & XIP_ADDR_MASK;
    // SAFETY: present entry from `src_pml4`.
    let src_pdpt = unsafe { &*(pdpt_src_addr as *const [u64; 512]) };

    tables.pml4.copy_from_slice(src_pml4);
    tables.pdpt.copy_from_slice(src_pdpt);
    tables.pd_alias.fill(0);
    tables.pt_alias.fill(0);

    // Optionally split the 2 MiB page containing CAR in the 4th GiB (pdpt[3])
    // to mark the reserved CAR prefix read-only and unmap the guard page.
    if let Some(prot) = car_prot {
        if src_pdpt[3] & present == 0 {
            return Err(ServiceError::InvalidParam);
        }
        let ro_end = prot
            .ro_base
            .checked_add(prot.ro_size)
            .ok_or(ServiceError::InvalidParam)?;
        if !prot.ro_base.is_multiple_of(4096)
            || prot.ro_size == 0
            || !prot.ro_size.is_multiple_of(4096)
            || !prot.guard_page.is_multiple_of(4096)
            || prot.ro_base < 0xc000_0000
            || ro_end > XIP_GIB_4
            || !(0xc000_0000..XIP_GIB_4).contains(&prot.guard_page)
        {
            return Err(ServiceError::InvalidParam);
        }
        let win_base = prot.ro_base & !(XIP_WINDOW_MAX - 1);
        let win_end = win_base + XIP_WINDOW_MAX;
        if ro_end > win_end || prot.guard_page < win_base || prot.guard_page >= win_end {
            return Err(ServiceError::InvalidParam);
        }
        if prot.guard_page >= prot.ro_base && prot.guard_page < ro_end {
            return Err(ServiceError::InvalidParam);
        }

        if src_pdpt[3] & leaf == 0 {
            let pd3_src_addr = src_pdpt[3] & XIP_ADDR_MASK;
            // SAFETY: present non-leaf PD3 from `src_pdpt`.
            let src_pd3 = unsafe { &*(pd3_src_addr as *const [u64; 512]) };
            tables.pd3.copy_from_slice(src_pd3);
        } else {
            for (i, entry) in tables.pd3.iter_mut().enumerate() {
                *entry = (0xc000_0000u64 + (i as u64) * XIP_WINDOW_MAX) | XIP_LEAF_2M_FLAGS;
            }
        }

        for (i, entry) in tables.pt_car.iter_mut().enumerate() {
            let page = win_base + (i as u64) * 4096;
            *entry = if page == prot.guard_page {
                0
            } else if page >= prot.ro_base && page < ro_end {
                page | XIP_PTE_RO_FLAGS
            } else {
                page | XIP_PTE_RW_FLAGS
            };
        }

        let car_pd_idx = ((win_base >> 21) & 0x1ff) as usize;
        tables.pd3[car_pd_idx] = (tables.pt_car.as_ptr() as u64) | XIP_DIR_FLAGS;
        tables.pdpt[3] = (tables.pd3.as_ptr() as u64) | XIP_DIR_FLAGS;
    }

    tables.pml4[0] = (tables.pdpt.as_ptr() as u64) | XIP_DIR_FLAGS;
    Ok(tables.pml4.as_ptr() as u64)
}

/// Populate the above-4 GiB read-only XIP alias window in `tables` (previously
/// initialized by [`init_ro_car_tables`]), mapping `[alias_vaddr .. +size)` to
/// `[phys_base .. +size)`.
///
/// Must be called while `CR0.WP == 0` if `tables` itself is marked read-only in
/// `pt_car`, followed by [`enable_wp_and_jump`] to flush TLB and latch `CR0.WP`.
pub fn map_xip_alias(
    tables: &mut XipAliasTables,
    alias_vaddr: u64,
    phys_base: u64,
    size: u64,
) -> Result<(), ServiceError> {
    let present = PageTableFlags::PRESENT.bits();

    // Alias window must sit strictly above 4 GiB (pdpt[4..512] of PML4[0]) and
    // be 2 MiB-aligned so it never collides with any 32-bit MMIO, CAR, or SPI.
    if !(XIP_GIB_4..XIP_GIB_512).contains(&alias_vaddr)
        || !alias_vaddr.is_multiple_of(XIP_WINDOW_MAX)
    {
        return Err(ServiceError::InvalidParam);
    }
    if !phys_base.is_multiple_of(4096)
        || size == 0
        || !size.is_multiple_of(4096)
        || size > XIP_WINDOW_MAX
        || phys_base.checked_add(size).is_none()
    {
        return Err(ServiceError::InvalidParam);
    }

    let alias_pdpt_idx = ((alias_vaddr >> 30) & 0x1ff) as usize;
    if tables.pdpt[alias_pdpt_idx] & present != 0 {
        // Refuse to clobber an existing mapping in `base_cr3`.
        return Err(ServiceError::InvalidParam);
    }

    tables.pd_alias.fill(0);
    tables.pt_alias.fill(0);

    let pages = (size / 4096) as usize;
    for (i, entry) in tables.pt_alias.iter_mut().enumerate().take(pages) {
        *entry = (phys_base + (i as u64) * 4096) | XIP_PTE_RO_FLAGS;
    }

    let alias_pd_idx = ((alias_vaddr >> 21) & 0x1ff) as usize;
    tables.pd_alias[alias_pd_idx] = (tables.pt_alias.as_ptr() as u64) | XIP_DIR_FLAGS;
    tables.pdpt[alias_pdpt_idx] = (tables.pd_alias.as_ptr() as u64) | XIP_DIR_FLAGS;
    Ok(())
}

/// Build CAR-resident page tables in `tables` in one shot (composes
/// [`init_ro_car_tables`] and [`map_xip_alias`]).
///
/// # Safety
/// Same as [`init_ro_car_tables`].
pub unsafe fn build_xip_alias_tables(
    tables: &mut XipAliasTables,
    base_cr3: u64,
    alias_vaddr: u64,
    phys_base: u64,
    size: u64,
    car_prot: Option<CarProtection>,
) -> Result<u64, ServiceError> {
    // SAFETY: caller upholds `init_ro_car_tables` contract.
    let cr3 = unsafe { init_ro_car_tables(tables, base_cr3, car_prot) }?;
    map_xip_alias(tables, alias_vaddr, phys_base, size)?;
    Ok(cr3)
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
    fn xip_alias_maps_above_4gib_and_protects_car_prefix() {
        let alias_vaddr = 0x1_0000_0000u64;
        let car_prot = CarProtection {
            ro_base: 0xfe00_0000,
            ro_size: 0x7000,
            guard_page: 0xfe00_7000,
        };
        for gib in [false, true] {
            let base = heap(gib, &[]).unwrap();
            for slot_phys in [0xffc1_1000u64, 0xffdf_1000u64] {
                let mut alias = std::boxed::Box::new(XipAliasTables::new());
                let size = 0x1_b000u64; // 27 pages (4 KiB-aligned)
                let cr3 = unsafe {
                    build_xip_alias_tables(
                        &mut alias,
                        base.base,
                        alias_vaddr,
                        slot_phys,
                        size,
                        Some(car_prot),
                    )
                }
                .unwrap();
                let mapper = unsafe {
                    OffsetPageTable::new(&mut *(cr3 as *mut PageTable), VirtAddr::zero())
                };
                // Start, middle, and last byte of aliased romstage resolve to the active slot.
                assert_eq!(
                    mapper.translate_addr(VirtAddr::new(alias_vaddr)),
                    Some(PhysAddr::new(slot_phys))
                );
                assert_eq!(
                    mapper.translate_addr(VirtAddr::new(alias_vaddr + 0x1234)),
                    Some(PhysAddr::new(slot_phys + 0x1234))
                );
                assert_eq!(
                    mapper.translate_addr(VirtAddr::new(alias_vaddr + 0x1_afff)),
                    Some(PhysAddr::new(slot_phys + 0x1_afff))
                );
                // First page past romstage is unmapped (catches OOB jumps/reads).
                assert_eq!(
                    mapper.translate_addr(VirtAddr::new(alias_vaddr + 0x1_b000)),
                    None
                );
                // Alias PTEs are read-only with Accessed preset so CPU never writes PTEs.
                assert_eq!(alias.pt_alias[0] & 0xfff, 0x025);
                assert_eq!(alias.pt_alias[26] & 0xfff, 0x025);
                assert_eq!(alias.pt_alias[27], 0);
                // CAR prefix is read-only, guard page is not-present, writable CAR is RW.
                assert_eq!(alias.pt_car[0] & 0xfff, 0x025);
                assert_eq!(alias.pt_car[6] & 0xfff, 0x025);
                assert_eq!(alias.pt_car[7], 0);
                assert_eq!(alias.pt_car[8] & 0xfff, 0x067);
                assert_eq!(
                    mapper.translate_addr(VirtAddr::new(0xfe00_7000)),
                    None,
                    "CAR guard page must be unmapped"
                );
                // Restoring base_cr3 automatically unmaps alias_vaddr above 4 GiB.
                let base_mapper = unsafe {
                    OffsetPageTable::new(&mut *(base.base as *mut PageTable), VirtAddr::zero())
                };
                assert_eq!(base_mapper.translate_addr(VirtAddr::new(alias_vaddr)), None);
                // Low DRAM, writable CAR, MMIO, and 16 MiB SPI flash remain identity-mapped.
                for id_addr in [
                    0x0000_2000u64,
                    0x0100_0000,
                    0xfe00_0000,
                    0xfe00_8000,
                    0xfe00_ffff,
                    0xfed0_1000,
                    0xff00_0000,
                    0xffc0_0000,
                    0xfffd_0000,
                    0xffff_fff0,
                ] {
                    assert_eq!(
                        mapper.translate_addr(VirtAddr::new(id_addr)),
                        Some(PhysAddr::new(id_addr)),
                        "identity broken at {id_addr:#x}"
                    );
                }
            }
        }
    }

    #[test]
    fn xip_alias_rejects_bad_alignment_low_4gib_and_oversized_ranges() {
        let base = heap(false, &[]).unwrap();
        let mut alias = std::boxed::Box::new(XipAliasTables::new());
        // Alias inside low 4 GiB rejected (must be >= 4 GiB)
        assert!(
            unsafe {
                build_xip_alias_tables(&mut alias, base.base, 0xfe40_0000, 0xffc1_1000, 4096, None)
            }
            .is_err()
        );
        // Alias not 2 MiB-aligned
        assert!(
            unsafe {
                build_xip_alias_tables(
                    &mut alias,
                    base.base,
                    0x1_0000_1000,
                    0xffc1_1000,
                    4096,
                    None,
                )
            }
            .is_err()
        );
        // Phys not 4 KiB-aligned
        assert!(
            unsafe {
                build_xip_alias_tables(
                    &mut alias,
                    base.base,
                    0x1_0000_0000,
                    0xffc1_0200,
                    4096,
                    None,
                )
            }
            .is_err()
        );
        // Non-4 KiB-multiple size, zero, or > 2 MiB size rejected
        assert!(
            unsafe {
                build_xip_alias_tables(
                    &mut alias,
                    base.base,
                    0x1_0000_0000,
                    0xffc1_1000,
                    0x1_2300,
                    None,
                )
            }
            .is_err()
        );
        assert!(
            unsafe {
                build_xip_alias_tables(&mut alias, base.base, 0x1_0000_0000, 0xffc1_1000, 0, None)
            }
            .is_err()
        );
        assert!(
            unsafe {
                build_xip_alias_tables(
                    &mut alias,
                    base.base,
                    0x1_0000_0000,
                    0xffc1_1000,
                    0x20_1000,
                    None,
                )
            }
            .is_err()
        );
    }
}
