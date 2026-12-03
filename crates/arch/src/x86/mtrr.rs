//! Physical cacheability planning and per-CPU MTRR installation.
//!
//! The BSP plans once from physical RAM, before firmware allocations split the
//! OS memory map. UC holes and explicit WC apertures are part of the solution;
//! an insufficient MSR budget is an error, never a partial RAM mapping.
//!
//! Before MP, `install_final_solution` plans RAM and optional WC together.
//! Platforms allocating PCI after MP use `install_write_combining`: a
//! synchronized, additive update that preserves vendor-specific RAM policy.
//! Both paths consume the PCI allocator's prefetchable VGA apertures.

use crate::x86::msr::{rdmsr, wrmsr};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use fstart_core::services::ServiceError;
use heapless::Vec;
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

mod wc;
pub use wc::install_write_combining;

pub const IA32_MTRR_PHYSBASE0: u32 = 0x200;
pub const IA32_MTRR_PHYSMASK0: u32 = 0x201;
pub const IA32_MTRR_CAP: u32 = 0xfe;
pub const IA32_MTRR_DEF_TYPE: u32 = 0x2ff;
pub const IA32_MTRR_FIX64K_00000: u32 = 0x250;
pub const IA32_MTRR_FIX16K_80000: u32 = 0x258;
pub const IA32_MTRR_FIX16K_A0000: u32 = 0x259;
pub const IA32_MTRR_FIX4K_C0000: u32 = 0x268;
pub const MTRR_TYPE_UNCACHEABLE: u64 = 0;
pub const MTRR_TYPE_WRITE_COMBINING: u64 = 1;
pub const MTRR_TYPE_WRITE_PROTECT: u64 = 5;
pub const MTRR_TYPE_WRITE_BACK: u64 = 6;
const FIXED_ENABLE: u64 = 1 << 10;
const ENABLE: u64 = 1 << 11;
const VALID: u64 = 1 << 11;
const ONE_MIB: u64 = 0x100000;
const MAX_MTRRS: usize = 32;
const MAX_RANGES: usize = 64;
const MAX_RAM_RANGES: usize = 16;
pub(crate) const FIXED_MSRS: [u32; 11] = [
    0x250, 0x258, 0x259, 0x268, 0x269, 0x26a, 0x26b, 0x26c, 0x26d, 0x26e, 0x26f,
];

/// Cache types supported by the physical-map planner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CacheType {
    Uncacheable = 0,
    WriteCombining = 1,
    WriteBack = 6,
}
impl CacheType {
    fn name(self) -> &'static str {
        match self {
            Self::Uncacheable => "UC",
            Self::WriteCombining => "WC",
            Self::WriteBack => "WB",
        }
    }
}

/// CPU limits, also usable by host-side planner tests without privileged I/O.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub variable_count: usize,
    pub physical_bits: u8,
    pub fixed: bool,
    pub write_combining: bool,
}
impl Capabilities {
    /// # Safety
    /// The current CPU must implement MTRRs.
    pub unsafe fn current() -> Self {
        let cap = unsafe { rdmsr(IA32_MTRR_CAP) };
        Self {
            variable_count: (cap & 0xff) as usize,
            physical_bits: crate::x86::physical_address_bits() as u8,
            fixed: cap & (1 << 8) != 0,
            write_combining: cap & (1 << 10) != 0,
        }
    }
    fn limit(self) -> u64 {
        1u64 << self.physical_bits
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Range {
    base: u64,
    end: u64,
    kind: CacheType,
}

/// Complete immutable solution; applying it does not run the planner again.
#[derive(Clone, Debug)]
pub struct Plan {
    caps: Capabilities,
    default: CacheType,
    ranges: Vec<Range, MAX_MTRRS>,
}

fn chunks(base: u64, size: u64) -> impl Iterator<Item = (u64, u64)> {
    let mut next = base;
    let mut remaining = size;
    core::iter::from_fn(move || {
        if remaining == 0 {
            return None;
        }
        let max_size = 1u64 << (63 - remaining.leading_zeros());
        let size = if next == 0 {
            max_size
        } else {
            max_size.min(next.isolate_lowest_one())
        };
        let base = next;
        next += size;
        remaining -= size;
        Some((base, size))
    })
}

impl Plan {
    /// Build a complete map. Variable RAM/WC ranges must be page-aligned and
    /// not overlap. With fixed MTRRs, conventional memory uses the PC fixed
    /// policy (including sub-page EBDA reservations). Unspecified memory is UC.
    pub fn build(
        caps: Capabilities,
        ram: impl IntoIterator<Item = (u64, u64)>,
        wc: impl IntoIterator<Item = (u64, u64)>,
    ) -> Result<Self, ServiceError> {
        if !(32..=52).contains(&caps.physical_bits) || caps.variable_count > MAX_MTRRS {
            return Err(ServiceError::NotSupported);
        }
        let mut occupied: Vec<Range, MAX_RANGES> = Vec::new();
        for (mut base, size, kind) in ram
            .into_iter()
            .map(|(base, size)| (base, size, CacheType::WriteBack))
            .chain(
                wc.into_iter()
                    .map(|(base, size)| (base, size, CacheType::WriteCombining)),
            )
        {
            if size == 0 {
                continue;
            }
            let end = base.checked_add(size).ok_or(ServiceError::InvalidParam)?;
            if caps.fixed && kind == CacheType::WriteBack && end <= ONE_MIB {
                continue;
            }
            if base & 0xfff != 0
                || end & 0xfff != 0
                || end > caps.limit()
                || (caps.fixed && kind == CacheType::WriteCombining && base < ONE_MIB)
            {
                return Err(ServiceError::InvalidParam);
            }
            if kind == CacheType::WriteCombining && !caps.write_combining {
                return Err(ServiceError::NotSupported);
            }
            if caps.fixed && kind == CacheType::WriteBack && base <= ONE_MIB {
                base = 0;
            }
            occupied
                .push(Range { base, end, kind })
                .map_err(|_| ServiceError::NotSupported)?;
        }
        if !occupied
            .iter()
            .any(|range| range.kind == CacheType::WriteBack)
        {
            return Err(ServiceError::NoDevice);
        }
        occupied.sort_unstable_by_key(|range| range.base);
        let mut map: Vec<Range, MAX_RANGES> = Vec::new();
        let mut cursor = 0;
        for range in occupied {
            if range.base < cursor {
                return Err(ServiceError::InvalidParam);
            }
            if range.base > cursor {
                map.push(Range {
                    base: cursor,
                    end: range.base,
                    kind: CacheType::Uncacheable,
                })
                .map_err(|_| ServiceError::NotSupported)?;
            }
            if let Some(previous) = map.last_mut()
                && previous.end == range.base
                && previous.kind == range.kind
            {
                previous.end = range.end;
            } else {
                map.push(range).map_err(|_| ServiceError::NotSupported)?;
            }
            cursor = range.end;
        }
        if cursor < caps.limit() {
            map.push(Range {
                base: cursor,
                end: caps.limit(),
                kind: CacheType::Uncacheable,
            })
            .map_err(|_| ServiceError::NotSupported)?;
        }
        let uc = Self::candidate(caps, &map, CacheType::Uncacheable);
        let wb = Self::candidate(caps, &map, CacheType::WriteBack);
        match (uc, wb) {
            (Ok(uc), Ok(wb)) => Ok(if wb.ranges.len() < uc.ranges.len() {
                wb
            } else {
                uc
            }),
            (Ok(plan), Err(_)) | (Err(_), Ok(plan)) => Ok(plan),
            (Err(uc), Err(wb)) => {
                fstart_log::warn!(
                    "mtrr: need {} variable ranges, have {}",
                    uc.min(wb),
                    caps.variable_count
                );
                Err(ServiceError::NotSupported)
            }
        }
    }

    fn candidate(caps: Capabilities, map: &[Range], default: CacheType) -> Result<Self, usize> {
        let mut plan = Self {
            caps,
            default,
            ranges: Vec::new(),
        };
        let mut required = 0;
        if default == CacheType::Uncacheable {
            required += plan.add_write_back(map);
        }
        for range in map
            .iter()
            .filter(|range| range.kind != default && range.kind != CacheType::WriteBack)
        {
            let base = if caps.fixed && range.base < ONE_MIB {
                if range.end <= ONE_MIB {
                    continue;
                }
                ONE_MIB
            } else {
                range.base
            };
            required += plan.add_chunks(base, range.end, range.kind);
        }
        if required > caps.variable_count {
            Err(required)
        } else {
            Ok(plan)
        }
    }

    /// The WB ranges of `map` over a UC default. RAM ranges with only UC
    /// holes between them may share one WB cover with the holes carved out
    /// (UC wins where variable MTRRs overlap), so a page reserved inside DRAM
    /// costs its own carve-out rather than splitting the RAM around it. The
    /// grouping with the fewest MTRRs is taken; ties keep RAM ranges apart.
    fn add_write_back(&mut self, map: &[Range]) -> usize {
        let ram: Vec<usize, MAX_RANGES> = (0..map.len())
            .filter(|&index| map[index].kind == CacheType::WriteBack)
            .collect();
        // Whether RAM ranges `k` and `k + 1` have only a UC hole between them.
        let joinable =
            |k: usize| ram[k + 1] == ram[k] + 2 && map[ram[k] + 1].kind == CacheType::Uncacheable;
        // best[j]: the fewest MTRRs for RAM ranges 0..j, the last group of
        // which starts at RAM range first[j].
        let mut best = [usize::MAX; MAX_RANGES + 1];
        let mut first = [0; MAX_RANGES + 1];
        best[0] = 0;
        for last in 0..ram.len() {
            for start in (0..=last).rev() {
                let cost = best[start] + Cover::new(self.caps, map, ram[start], ram[last]).cost();
                if cost < best[last + 1] {
                    best[last + 1] = cost;
                    first[last + 1] = start;
                }
                if start == 0 || !joinable(start - 1) {
                    break;
                }
            }
        }
        let mut required = 0;
        let mut end = ram.len();
        while end > 0 {
            let start = first[end];
            required += Cover::new(self.caps, map, ram[start], ram[end - 1]).add_to(self);
            end = start;
        }
        required
    }

    fn add_chunks(&mut self, base: u64, end: u64, kind: CacheType) -> usize {
        let mut required = 0;
        for (base, size) in chunks(base, end - base) {
            required += 1;
            if self.ranges.len() < self.caps.variable_count {
                self.ranges
                    .push(Range {
                        base,
                        end: base + size,
                        kind,
                    })
                    .expect("validated variable count");
            }
        }
        required
    }

    /// Print the chosen default and every programmed variable range once.
    pub fn print(&self) {
        fstart_log::info!(
            "mtrr: solution default={} used={}/{} fixed={}",
            self.default.name(),
            self.ranges.len(),
            self.caps.variable_count,
            self.caps.fixed
        );
        if self.caps.fixed {
            fstart_log::info!(
                "mtrr: fixed 0x0..0xa0000 WB, 0xa0000..0xc0000 UC, 0xc0000..0x100000 WB"
            );
        }
        for (index, range) in self.ranges.iter().enumerate() {
            fstart_log::info!(
                "mtrr: {} {:#x}..{:#x} {}",
                index,
                range.base,
                range.end,
                range.kind.name()
            );
        }
    }

    /// # Safety
    /// BSP-only RAM-stage operation, with interrupts disabled and APs not yet
    /// running. This must never execute from CAR. APs receive the resulting MSRs.
    pub unsafe fn apply(&self) -> Result<(), ServiceError> {
        let current = unsafe { Capabilities::current() };
        if current.variable_count != self.caps.variable_count
            || current.physical_bits != self.caps.physical_bits
            || current.fixed != self.caps.fixed
            || current.write_combining != self.caps.write_combining
        {
            return Err(ServiceError::NotSupported);
        }
        unsafe {
            // Flush dirty RAM before CD=1, never afterwards (i945/Atom).
            if !x86::controlregs::cr0().contains(x86::controlregs::Cr0::CR0_CACHE_DISABLE) {
                crate::x86::writeback_invalidate_caches();
            }
            disable_cache();
            let cr4 = x86::controlregs::cr4();
            x86::controlregs::cr4_write(cr4 & !x86::controlregs::Cr4::CR4_ENABLE_GLOBAL_PAGES);
            let cr3 = x86::controlregs::cr3();
            x86::controlregs::cr3_write(cr3);
            wrmsr(IA32_MTRR_DEF_TYPE, 0);
            setup_fixed_low_memory();
            for index in 0..current.variable_count {
                clear_variable(index as u32);
            }
            for (index, range) in self.ranges.iter().enumerate() {
                set_variable(
                    index as u32,
                    range.base,
                    range.end - range.base,
                    range.kind as u64,
                );
            }
            wrmsr(
                IA32_MTRR_DEF_TYPE,
                self.default as u64 | ENABLE | if current.fixed { FIXED_ENABLE } else { 0 },
            );
            x86::controlregs::cr3_write(cr3);
            x86::controlregs::cr4_write(cr4);
            enable_cache();
        }
        ROM_SLOT.store(0, Ordering::Release);
        Ok(())
    }
}

/// One WB variable-MTRR cover over a UC default: the WB ranges
/// `map[first..=last]` and the UC holes between them, carved out. Its end
/// may round up into the UC space after `last`, with a carve-out for the
/// rounding when below 4 GiB or followed by another non-UC range. For the
/// trailing WB range above 4 GiB, rounding up does not carve out the tail
/// hole (matching coreboot's MTRR solver: an OS placing MMIO there overrides
/// cacheability via PAT).
struct Cover<'a> {
    caps: Capabilities,
    holes: &'a [Range],
    base: u64,
    ram_end: u64,
    end: u64,
    carve_tail: bool,
}

impl<'a> Cover<'a> {
    fn new(caps: Capabilities, map: &'a [Range], first: usize, last: usize) -> Self {
        let base = map[first].base;
        let ram_end = map[last].end;
        let next_non_uc = map[last + 1..]
            .iter()
            .find(|next| next.kind != CacheType::Uncacheable);
        let limit = next_non_uc.map_or(caps.limit(), |next| next.base);
        let carve_tail = base < FOUR_GIB || next_non_uc.is_some();
        let mut end = ram_end;
        let mut cost = chunks(base, end - base).count();
        // UC carve-outs may optimize high RAM too, not just low RAM.
        for shift in ram_end.trailing_zeros() + 1..=caps.physical_bits as u32 {
            let Some(rounded) = ram_end.checked_next_multiple_of(1u64 << shift) else {
                break;
            };
            if rounded > limit {
                break;
            }
            let tail_cost = if carve_tail {
                chunks(ram_end, rounded - ram_end).count()
            } else {
                0
            };
            let next_cost = chunks(base, rounded - base).count() + tail_cost;
            if next_cost < cost {
                cost = next_cost;
                end = rounded;
            }
        }
        Self {
            caps,
            // `first == last` has none; the filter skips the WB ranges.
            holes: &map[first..last],
            base,
            ram_end,
            end,
            carve_tail,
        }
    }

    /// Below 1 MiB the fixed MTRRs, when present, decide.
    fn variable(&self) -> bool {
        !(self.caps.fixed && self.ram_end <= ONE_MIB)
    }

    /// The UC holes as variable ranges.
    fn carve_outs(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        let floor = if self.caps.fixed { ONE_MIB } else { 0 };
        self.holes
            .iter()
            .filter(move |hole| hole.kind == CacheType::Uncacheable && hole.end > floor)
            .map(move |hole| (hole.base.max(floor), hole.end))
    }

    fn cost(&self) -> usize {
        if !self.variable() {
            return 0;
        }
        let tail = if self.carve_tail {
            chunks(self.ram_end, self.end - self.ram_end).count()
        } else {
            0
        };
        chunks(self.base, self.end - self.base).count()
            + tail
            + self
                .carve_outs()
                .map(|(base, end)| chunks(base, end - base).count())
                .sum::<usize>()
    }

    fn add_to(&self, plan: &mut Plan) -> usize {
        if !self.variable() {
            return 0;
        }
        let mut required = plan.add_chunks(self.base, self.end, CacheType::WriteBack);
        if self.carve_tail {
            required += plan.add_chunks(self.ram_end, self.end, CacheType::Uncacheable);
        }
        for (base, end) in self.carve_outs() {
            required += plan.add_chunks(base, end, CacheType::Uncacheable);
        }
        required
    }
}

#[derive(Clone, Copy)]
struct WbRange {
    base: u64,
    size: u64,
}
// Atomics keep the safe publication API free of mutable-static references.
// Logical updates remain BSP-only and precede AP startup.
static WB_RANGES: [(AtomicU64, AtomicU64); MAX_RAM_RANGES] =
    [const { (AtomicU64::new(0), AtomicU64::new(0)) }; MAX_RAM_RANGES];
static WB_RANGE_COUNT: AtomicUsize = AtomicUsize::new(0);
static FINAL_READY: AtomicBool = AtomicBool::new(false);
// Zero means no temporary ROM slot; otherwise the owned slot plus one.
static ROM_SLOT: AtomicUsize = AtomicUsize::new(0);

/// Publish hardware RAM before firmware/table allocations split the OS map.
/// BSP-only, before MP initialization. Invalid input is rejected, not truncated.
pub fn set_ram_wb_ranges(ranges: &[(u64, u64)]) -> Result<(), ServiceError> {
    set_ram_wb_ranges_from(ranges.iter().copied())
}
pub fn set_ram_wb_ranges_from(
    ranges: impl IntoIterator<Item = (u64, u64)>,
) -> Result<(), ServiceError> {
    let mut checked: Vec<WbRange, MAX_RAM_RANGES> = Vec::new();
    for (base, size) in ranges.into_iter().filter(|(_, size)| *size != 0) {
        let end = base.checked_add(size).ok_or(ServiceError::InvalidParam)?;
        if end > ONE_MIB && (base & 0xfff != 0 || end & 0xfff != 0) {
            return Err(ServiceError::InvalidParam);
        }
        checked
            .push(WbRange { base, size })
            .map_err(|_| ServiceError::NotSupported)?;
    }
    for ((base, size), range) in WB_RANGES.iter().zip(checked.iter()) {
        base.store(range.base, Ordering::Relaxed);
        size.store(range.size, Ordering::Relaxed);
    }
    WB_RANGE_COUNT.store(checked.len(), Ordering::Release);
    FINAL_READY.store(false, Ordering::Release);
    Ok(())
}
fn ram_ranges() -> impl Iterator<Item = (u64, u64)> + Clone {
    (0..WB_RANGE_COUNT.load(Ordering::Acquire)).map(|index| {
        let (base, size) = &WB_RANGES[index];
        (base.load(Ordering::Relaxed), size.load(Ordering::Relaxed))
    })
}

impl Plan {
    /// [`Plan::build`] for RAM above 4 GiB that need not be cached: when
    /// the variable MTRRs run out, retry with the RAM below 4 GiB only, like
    /// coreboot's MTRR solver ("retrying excluding ranges above 4GiB"). The
    /// RAM above 4 GiB is then uncacheable until the OS reprograms the
    /// MTRRs; PAT cannot make MTRR-UC memory cacheable.
    pub fn build_ram<R>(
        caps: Capabilities,
        ram: R,
        wc: impl IntoIterator<Item = (u64, u64)> + Clone,
    ) -> Result<Self, ServiceError>
    where
        R: IntoIterator<Item = (u64, u64)> + Clone,
    {
        Self::build(caps, ram.clone(), wc.clone()).or_else(|error| {
            if error != ServiceError::NotSupported {
                return Err(error);
            }
            let low = ram.into_iter().filter_map(|(base, size)| {
                let end = base.saturating_add(size).min(FOUR_GIB);
                (base < end).then(|| (base, end - base))
            });
            let plan = Self::build(caps, low, wc)?;
            fstart_log::warn!("mtrr: ran out of variable MTRRs; RAM above 4 GiB is left uncached");
            Ok(plan)
        })
    }

    /// The final BSP solution. Coverage is given up in order of cost to the
    /// OS: first the optional WC apertures, then RAM above 4 GiB. RAM below
    /// 4 GiB is required.
    pub fn final_solution<R>(
        caps: Capabilities,
        ram: R,
        wc: &[(u64, u64)],
    ) -> Result<Self, ServiceError>
    where
        R: IntoIterator<Item = (u64, u64)> + Clone,
    {
        Self::build(caps, ram.clone(), wc.iter().copied()).or_else(|error| {
            if error != ServiceError::NotSupported {
                return Err(error);
            }
            if !wc.is_empty() {
                fstart_log::warn!(
                    "mtrr: WC apertures do not fit; preserving complete RAM coverage"
                );
            }
            Self::build_ram(caps, ram, [])
        })
    }
}

const FOUR_GIB: u64 = 1 << 32;

/// Final BSP plan (see [`Plan::final_solution`]).
/// # Safety
/// Same requirements as [`Plan::apply`].
pub unsafe fn install_final_solution(wc: &[(u64, u64)]) -> Result<(), ServiceError> {
    let caps = unsafe { Capabilities::current() };
    let plan = Plan::final_solution(caps, ram_ranges(), wc)?;
    plan.print();
    unsafe {
        plan.apply()?;
    }
    FINAL_READY.store(true, Ordering::Release);
    Ok(())
}

/// Bootstrap RAM caching, before PCI resources are known. Not an MP plan.
/// # Safety
/// Same requirements as [`Plan::apply`].
pub unsafe fn setup_ram_wb() -> Result<(), ServiceError> {
    let plan = Plan::build_ram(unsafe { Capabilities::current() }, ram_ranges(), [])?;
    unsafe { plan.apply() }
}

/// Ensure the BSP solution exists even on platforms without a PCI-phase hook.
/// # Safety
/// BSP-only, with the requirements of [`Plan::apply`], before AP startup.
pub(crate) unsafe fn prepare_for_mp() -> Result<(), ServiceError> {
    if !FINAL_READY.load(Ordering::Acquire) {
        unsafe {
            install_final_solution(&[])?;
        }
    }
    unsafe { set_boot_rom_wp(false) }
}

/// Packed SIPI MSR record. The assembly consumes three little-endian u32s.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
pub struct MsrEntry {
    pub index: u32,
    pub low: u32,
    pub high: u32,
}
impl MsrEntry {
    pub const fn new(index: u32, value: u64) -> Self {
        Self {
            index,
            low: value as u32,
            high: (value >> 32) as u32,
        }
    }
    pub const fn value(&self) -> u64 {
        self.low as u64 | (self.high as u64) << 32
    }
}
/// MTRRs + PAT + DEF_TYPE, plus room for vendor MSRs CPU drivers add around
/// the architectural snapshot.
const MAX_SIPI_MSRS: usize = 2 * MAX_MTRRS + 11 + 2 + 8;
/// Ordered MSR writes every AP replays with caching disabled.
pub type SipiMsrs = Vec<MsrEntry, MAX_SIPI_MSRS>;

/// Capture the final BSP state, including PAT, for APs to replay before caching.
/// # Safety
/// BSP-only, before SIPI; all CPUs must have compatible MTRR/PAT capabilities.
pub unsafe fn snapshot_for_sipi() -> Result<SipiMsrs, ServiceError> {
    unsafe {
        prepare_for_mp()?;
    }
    snapshot_msrs(
        unsafe { Capabilities::current() },
        crate::x86::cpuid(1).3 & (1 << 16) != 0,
        |index| unsafe { rdmsr(index) },
    )
}

/// Snapshot the current CPU's MTRRs and PAT through `read`, ending with
/// IA32_MTRR_DEF_TYPE, for vendor CPU drivers that read the MTRRs their own
/// way (AMD: with the fixed MTRRs' RdDram/WrDram bits exposed).
pub fn snapshot_with(mut read: impl FnMut(u32) -> u64) -> Result<SipiMsrs, ServiceError> {
    let cap = read(IA32_MTRR_CAP);
    let caps = Capabilities {
        variable_count: (cap & 0xff) as usize,
        physical_bits: 0,
        fixed: cap & (1 << 8) != 0,
        write_combining: cap & (1 << 10) != 0,
    };
    snapshot_msrs(caps, crate::x86::cpuid(1).3 & (1 << 16) != 0, read)
}

fn snapshot_msrs(
    cap: Capabilities,
    pat: bool,
    mut read: impl FnMut(u32) -> u64,
) -> Result<SipiMsrs, ServiceError> {
    if cap.variable_count > MAX_MTRRS {
        return Err(ServiceError::NotSupported);
    }
    let mut entries = Vec::new();
    let mut save = |index| {
        let value = read(index);
        entries
            .push(MsrEntry {
                index,
                low: value as u32,
                high: (value >> 32) as u32,
            })
            .map_err(|_| ServiceError::NotSupported)
    };
    if cap.fixed {
        for index in FIXED_MSRS {
            save(index)?;
        }
    }
    for index in 0..cap.variable_count as u32 {
        save(IA32_MTRR_PHYSBASE0 + index * 2)?;
        save(IA32_MTRR_PHYSMASK0 + index * 2)?;
    }
    if pat {
        save(crate::x86::cpu::msr::PAT.index())?;
    }
    // Enable/default type last, after all fixed/variable MTRRs and PAT.
    save(IA32_MTRR_DEF_TYPE)?;
    Ok(entries)
}

/// # Safety
/// CPU must support MTRRs.
pub unsafe fn variable_count() -> u32 {
    unsafe { (rdmsr(IA32_MTRR_CAP) & 0xff) as u32 }
}
/// # Safety
/// CPU must support MTRRs.
pub unsafe fn fixed_supported() -> bool {
    unsafe { rdmsr(IA32_MTRR_CAP) & (1 << 8) != 0 }
}
pub fn encode_variable(base: u64, size: u64, ty: u64) -> (u64, u64) {
    let mask = crate::x86::physical_address_mask();
    ((base & mask) | ty, (!size.wrapping_sub(1) & mask) | VALID)
}
/// # Safety
/// Naturally aligned power-of-two range, valid CPU index; caller coordinates caches.
pub unsafe fn set_variable(index: u32, base: u64, size: u64, ty: u64) {
    let (base, mask) = encode_variable(base, size, ty);
    unsafe {
        wrmsr(IA32_MTRR_PHYSBASE0 + index * 2, base);
        wrmsr(IA32_MTRR_PHYSMASK0 + index * 2, mask);
    }
}
/// # Safety
/// Valid MTRR index; caller coordinates cacheability updates.
pub unsafe fn clear_variable(index: u32) {
    unsafe {
        wrmsr(IA32_MTRR_PHYSMASK0 + index * 2, 0);
        wrmsr(IA32_MTRR_PHYSBASE0 + index * 2, 0);
    }
}
/// # Safety
/// Valid MTRR index on the current CPU.
pub unsafe fn read_variable(index: u32) -> (u64, u64) {
    unsafe {
        (
            rdmsr(IA32_MTRR_PHYSBASE0 + index * 2),
            rdmsr(IA32_MTRR_PHYSMASK0 + index * 2),
        )
    }
}
pub const fn is_valid_mask(mask: u64) -> bool {
    mask & VALID != 0
}
pub fn decode_base(base: u64) -> u64 {
    base & crate::x86::physical_address_mask()
}
pub const fn decode_type(base: u64) -> u64 {
    base & 0xff
}
pub fn decode_size(mask: u64) -> u64 {
    let phys = crate::x86::physical_address_mask();
    (!(mask & phys) & phys).wrapping_add(0x1000)
}

/// # Safety
/// Only in RAM, never in CAR. Caller uses the architectural MTRR sequence.
pub unsafe fn disable_cache() {
    unsafe {
        let cr0 = x86::controlregs::cr0();
        x86::controlregs::cr0_write(
            (cr0 | x86::controlregs::Cr0::CR0_CACHE_DISABLE)
                & !x86::controlregs::Cr0::CR0_NOT_WRITE_THROUGH,
        );
        // Callers flush dirty data before this operation. Never WBINVD under
        // CD=1: it hangs on supported i945/Atom hardware.
    }
}
/// # Safety
/// MTRRs/PAT must describe a valid, coherent cacheability state.
pub unsafe fn enable_cache() {
    unsafe {
        x86::controlregs::cr0_write(
            x86::controlregs::cr0()
                & !(x86::controlregs::Cr0::CR0_CACHE_DISABLE
                    | x86::controlregs::Cr0::CR0_NOT_WRITE_THROUGH),
        );
    }
}
/// Legacy VGA window, the only uncached part of the fixed-MTRR range.
const VGA_WINDOW: core::ops::Range<u64> = 0xa0000..0xc0000;

/// Fixed-MTRR policy for the first MiB, as coreboot programs it: everything
/// is DRAM and write-back except the legacy VGA window. That includes the
/// PAM-shadowed BIOS area (0xc0000..1 MiB), where option ROMs and BIOS
/// payloads such as SeaBIOS run.
fn fixed_type(address: u64) -> CacheType {
    if VGA_WINDOW.contains(&address) {
        CacheType::Uncacheable
    } else {
        CacheType::WriteBack
    }
}

/// Value of the `index`th entry of [`FIXED_MSRS`]: eight ranges, one type
/// byte each.
fn fixed_msr_value(index: usize) -> u64 {
    let (base, step) = match index {
        0 => (0, 0x1_0000),
        1 => (0x8_0000, 0x4000),
        2 => (0xa_0000, 0x4000),
        n => (0xc_0000 + (n as u64 - 3) * 0x8000, 0x1000),
    };
    (0..8).fold(0, |value, range| {
        value | (fixed_type(base + range * step) as u64) << (range * 8)
    })
}

/// # Safety
/// CPU supports fixed MTRRs; all active CPUs must receive identical values.
pub unsafe fn setup_fixed_low_memory() {
    if !unsafe { fixed_supported() } {
        return;
    }
    for (index, msr) in FIXED_MSRS.into_iter().enumerate() {
        unsafe { wrmsr(msr, fixed_msr_value(index)) };
    }
}

/// Execute `update` with caches flushed/disabled, global TLB entries flushed,
/// and `IA32_MTRR_DEF_TYPE.E` cleared per Intel SDM Vol. 3 §11.11.8.
unsafe fn with_mtrrs_disabled(update: impl FnOnce()) {
    unsafe {
        if !x86::controlregs::cr0().contains(x86::controlregs::Cr0::CR0_CACHE_DISABLE) {
            crate::x86::writeback_invalidate_caches();
        }
        disable_cache();
        let cr4 = x86::controlregs::cr4();
        x86::controlregs::cr4_write(cr4 & !x86::controlregs::Cr4::CR4_ENABLE_GLOBAL_PAGES);
        let cr3 = x86::controlregs::cr3();
        x86::controlregs::cr3_write(cr3);
        let def = rdmsr(IA32_MTRR_DEF_TYPE);
        wrmsr(IA32_MTRR_DEF_TYPE, def & !ENABLE);
        update();
        wrmsr(IA32_MTRR_DEF_TYPE, def);
        x86::controlregs::cr3_write(cr3);
        x86::controlregs::cr4_write(cr4);
        enable_cache();
    }
}

/// Optional BSP-only ROM acceleration over an arbitrary naturally aligned
/// power-of-two flash MMIO window (e.g. ROM2 at `0xff00_0000` or AMD ROM3 at
/// `0xfd_0000_0000`). Never overwrite a RAM range or use an overlapping UC/WB
/// range with WP. Removing it clears only the slot we own.
///
/// # Safety
/// BSP-only RAM-stage operation (never CAR); caller removes this optimization
/// before AP mirroring or payload handoff.
pub unsafe fn set_rom_window_wp(base: u64, size: u64, enable: bool) -> Result<(), ServiceError> {
    if !enable {
        if let Some(index) = ROM_SLOT.swap(0, Ordering::AcqRel).checked_sub(1) {
            unsafe {
                with_mtrrs_disabled(|| clear_variable(index as u32));
            }
        }
        return Ok(());
    }
    if !size.is_power_of_two() || size < 0x1000 || !base.is_multiple_of(size) {
        return Err(ServiceError::InvalidParam);
    }
    let end = base.checked_add(size).ok_or(ServiceError::InvalidParam)?;
    let limit = 1u64 << crate::x86::physical_address_bits();
    if end > limit {
        return Err(ServiceError::InvalidParam);
    }
    if let Some(index) = ROM_SLOT.load(Ordering::Acquire).checked_sub(1) {
        let (cur_base, cur_mask) = unsafe { read_variable(index as u32) };
        if is_valid_mask(cur_mask)
            && decode_base(cur_base) == base
            && decode_size(cur_mask) == size
            && decode_type(cur_base) == MTRR_TYPE_WRITE_PROTECT
        {
            return Ok(());
        }
        return Err(ServiceError::InvalidParam);
    }
    let def_type = unsafe { rdmsr(IA32_MTRR_DEF_TYPE) };
    if def_type & ENABLE == 0 || def_type & 0xff != MTRR_TYPE_UNCACHEABLE {
        return Err(ServiceError::NotSupported);
    }
    let mut free = None;
    for index in 0..unsafe { variable_count() } {
        let (var_base, var_mask) = unsafe { read_variable(index) };
        if !is_valid_mask(var_mask) {
            free = Some(index);
            continue;
        }
        let start = decode_base(var_base);
        let var_end = start.saturating_add(decode_size(var_mask));
        if start < end && var_end > base {
            return Err(ServiceError::NotSupported);
        }
    }
    let index = free.ok_or(ServiceError::NotSupported)?;
    unsafe {
        with_mtrrs_disabled(|| set_variable(index, base, size, MTRR_TYPE_WRITE_PROTECT));
    }
    ROM_SLOT.store(index as usize + 1, Ordering::Release);
    Ok(())
}

/// Optional BSP-only ROM2 (`0xff00_0000..0x1_0000_0000`) acceleration.
/// # Safety
/// BSP-only; caller obeys stage-specific MTRR update requirements and removes
/// this optimization before AP mirroring or payload handoff.
pub unsafe fn set_boot_rom_wp(enable: bool) -> Result<(), ServiceError> {
    unsafe { set_rom_window_wp(0xff00_0000, 0x100_0000, enable) }
}

/// Add a WP variable MTRR for the reset-visible BIOS alias during CAR.
/// The caller has verified the BIOS decode; never round into adjacent space.
/// Existing mappings, including CAR itself, remain intact.
///
/// # Safety
/// BSP only during CAR, with other CPUs quiesced and exclusive cache-policy
/// ownership. The verified range contains only firmware ROM, is currently UC
/// (or already exactly WP), and has no writable or differently cached alias.
/// This is the additive ROM-cache operation used during Intel enhanced NEM;
/// do not flush or disable caches while the stack and data still live in CAR.
pub unsafe fn cache_car_bios_window(base: u64, size: u64) -> Result<(), ServiceError> {
    const TOP: u64 = 0x1_0000_0000;
    if !(0x1000..=0x0100_0000).contains(&size) || !size.is_multiple_of(0x1000) || base != TOP - size
    {
        return Err(ServiceError::InvalidParam);
    }
    if unsafe { rdmsr(IA32_MTRR_DEF_TYPE) } & (ENABLE | 0xff) != ENABLE {
        return Err(ServiceError::NotSupported);
    }
    let total_vars = unsafe { variable_count() };
    let mut installed_slots = [0u32; 16];
    let mut installed_count = 0usize;
    let rollback = |slots: &[u32]| {
        for &slot in slots {
            unsafe { clear_variable(slot) };
        }
    };
    let mut cur = base;
    while cur < TOP {
        let rem = TOP - cur;
        let align = 1u64 << cur.trailing_zeros();
        let max_pow2 = 1u64 << (63 - rem.leading_zeros());
        let chunk = align.min(max_pow2);
        let chunk_end = cur + chunk;
        let expected = encode_variable(cur, chunk, MTRR_TYPE_WRITE_PROTECT);
        let mut free = None;
        let mut already = false;
        for index in 0..total_vars {
            let pair = unsafe { read_variable(index) };
            if !is_valid_mask(pair.1) {
                free = free.or(Some(index));
                continue;
            }
            let start = decode_base(pair.0);
            let len = decode_size(pair.1);
            let Some(end) = start.checked_add(len) else {
                rollback(&installed_slots[..installed_count]);
                return Err(ServiceError::InvalidParam);
            };
            if !len.is_power_of_two() || start & (len - 1) != 0 {
                rollback(&installed_slots[..installed_count]);
                return Err(ServiceError::InvalidParam);
            }
            if start < chunk_end && cur < end {
                if pair != expected {
                    rollback(&installed_slots[..installed_count]);
                    return Err(ServiceError::NotSupported);
                }
                already = true;
            }
        }
        if !already {
            let Some(index) = free else {
                rollback(&installed_slots[..installed_count]);
                return Err(ServiceError::NotSupported);
            };
            if installed_count >= installed_slots.len() {
                rollback(&installed_slots[..installed_count]);
                return Err(ServiceError::NotSupported);
            }
            unsafe { set_variable(index, cur, chunk, MTRR_TYPE_WRITE_PROTECT) };
            if unsafe { read_variable(index) } != expected {
                unsafe { clear_variable(index) };
                rollback(&installed_slots[..installed_count]);
                return Err(ServiceError::HardwareError);
            }
            installed_slots[installed_count] = index;
            installed_count += 1;
        }
        cur = chunk_end;
    }
    Ok(())
}
#[cfg(test)]
mod tests;
