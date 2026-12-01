//! The H5's identity maps. Its Cortex-A53 needs Normal memory for exclusives
//! (the log's atomics) and unaligned accesses, so the SRAM bootblock and the
//! DRAM stage run with the MMU on at EL3, and the DRAM stage maps again at
//! EL2 once BL31 has returned there.

use fstart_arch::aarch64::cortex_a53;
use fstart_arch::aarch64::mmu::{
    ActiveMmu, Caches, El3, IdentityMap, MmuError, PageTable, Regime, Region, TablePool,
};
use fstart_core::description::Range;

/// SRAM A2, where TF-A's `sun50i_a64` BL31 runs.
pub(crate) const BL31_WINDOW: Range = Range::new(0x0004_4000, 0x0001_0000);

/// Boot ROM and SRAM A1, C and A2: the bootblock, the eGON header the
/// DRAM stage reads, and BL31's window.
const SRAM: Region = Region::normal(0, 0x0020_0000);
/// SoC peripherals, from the display engine at 16 MiB up to DRAM.
const MMIO: Region = Region::device(0x0100_0000, 0x3f00_0000);
const DRAM_BASE: u64 = 0x4000_0000;
/// The 2 GiB of DRAM the controller can decode.
const DRAM_WINDOW: u64 = 0x8000_0000;
const MIB2: u64 = 0x20_0000;

/// The bootblock's tables borrow BL31's window: only the DRAM stage loads
/// BL31, after the bootblock has turned its map off. Three pages cover a
/// DRAM size that ends inside a GiB.
const BOOTBLOCK_TABLES: usize = 3;
const _: () = assert!(BOOTBLOCK_TABLES as u64 * 4096 <= BL31_WINDOW.size);

/// The DRAM stage's tables: the EL3 map, then the EL2 map after BL31.
const DRAM_STAGE_TABLES: usize = 4;
static mut DRAM_STAGE_TABLES_MEM: [PageTable; DRAM_STAGE_TABLES] =
    [PageTable::EMPTY; DRAM_STAGE_TABLES];

pub(crate) type El3Mmu = ActiveMmu<'static, El3>;

/// The bootblock's map while the DRAM controller trains: SRAM, MMIO, and
/// the DRAM window as Device memory. The core never reads Device memory
/// speculatively, and the size probe's accesses reach the chips.
pub(crate) fn enable_bootblock() -> Result<El3Mmu, MmuError> {
    // SAFETY: BL31's SRAM A2 window is unused until the DRAM stage.
    let pool = unsafe { TablePool::from_raw(BL31_WINDOW.base as *mut PageTable, BOOTBLOCK_TABLES) };
    let dram = Region::device(DRAM_BASE, DRAM_WINDOW);
    enable_el3(pool, &[SRAM, MMIO, dram], Caches::Reset)
}

/// The bootblock's map once DRAM is trained: the populated DRAM becomes
/// Normal memory for loading the DRAM stage, and the rest of the window is
/// no longer mapped. The bootblock reads its media by PIO, so caching the
/// destination is safe; turning the map off writes it back before the jump.
pub(crate) fn bootblock_dram_trained(mmu: El3Mmu, dram: Range) -> Result<El3Mmu, MmuError> {
    let dram = Region::normal(dram.base, dram.size).no_execute();
    // SAFETY: until it returns, the remap runs only aligned, non-exclusive
    // accesses, to SRAM; the new map covers what the bootblock touches next.
    unsafe { mmu.remap(&[SRAM, MMIO, dram]) }
}

/// The DRAM stage's EL3 map: SRAM, MMIO and DRAM up to the end of the
/// stage, which holds the bootblock's handoff, its image, heap and stack.
/// [`dram_stage_sized`] maps the rest once the handoff says how much there is.
///
/// Call once: the map takes the stage's static table pages.
pub(crate) fn enable_dram_stage() -> Result<El3Mmu, MmuError> {
    let low_dram = Region::normal(DRAM_BASE, dram_stage_end()? - DRAM_BASE);
    // SAFETY: the DRAM stage calls this once, first thing in `main`, so
    // nothing else uses the pages.
    let pool =
        unsafe { TablePool::from_raw((&raw mut DRAM_STAGE_TABLES_MEM).cast(), DRAM_STAGE_TABLES) };
    enable_el3(pool, &[SRAM, MMIO, low_dram], Caches::Inherited)
}

/// Map the populated DRAM above the DRAM stage, which code at EL3 only
/// loads into: never executable.
pub(crate) fn dram_stage_sized(mmu: &mut El3Mmu, dram: Range) -> Result<(), MmuError> {
    if dram.base != DRAM_BASE || dram.size > DRAM_WINDOW {
        return Err(MmuError::InvalidRegion);
    }
    let stage_end = dram_stage_end()?;
    let dram_end = dram.base + dram.size;
    if dram_end <= stage_end {
        return Ok(());
    }
    let rest = Region::normal(stage_end, dram_end - stage_end).no_execute();
    // SAFETY: nothing touches DRAM above the stage before this returns.
    unsafe { mmu.map(rest) }
}

/// The end of the running DRAM stage's image, heap and stack, rounded up
/// to a 2 MiB block.
fn dram_stage_end() -> Result<u64, MmuError> {
    let windows =
        fstart_stage::boot::running_stage_windows().map_err(|_| MmuError::InvalidRegion)?;
    let end = windows.iter().map(|w| w.start + w.size).max();
    Ok(end.unwrap_or(DRAM_BASE).next_multiple_of(MIB2))
}

/// The DRAM stage's EL2 map after BL31: MMIO, the populated DRAM, and the
/// framebuffer Non-cacheable for the display engine's non-coherent scanout.
/// SRAM stays unmapped: BL31 lives in SRAM A2 and it is secure.
#[cfg(feature = "payload-uefi")]
pub(crate) fn enable_el2(
    pool: TablePool<'static>,
    dram: Range,
    framebuffer: Range,
) -> Result<ActiveMmu<'static, fstart_arch::aarch64::mmu::El2>, MmuError> {
    let regions = [
        MMIO,
        Region::normal(dram.base, dram.size),
        Region::non_cacheable(framebuffer.base, framebuffer.size),
    ];
    enable(pool, &regions, Caches::Inherited)
}

fn enable_el3(
    pool: TablePool<'static>,
    regions: &[Region],
    caches: Caches,
) -> Result<El3Mmu, MmuError> {
    // SAFETY: both stages run at EL3.
    unsafe { cortex_a53::enable_smp_coherency() };
    enable(pool, regions, caches)
}

fn enable<R: Regime>(
    pool: TablePool<'static>,
    regions: &[Region],
    caches: Caches,
) -> Result<ActiveMmu<'static, R>, MmuError> {
    // SAFETY: every map above covers the stage's code, data, stack and MMIO.
    unsafe { IdentityMap::new(pool, regions)?.enable(caches) }
}
