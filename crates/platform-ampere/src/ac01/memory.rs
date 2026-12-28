// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2020 - 2024, Ampere Computing LLC. All rights reserved.

//! Fixed windows of the address map, from edk2-platforms AmpereAltraPkg
//! `Ac01.h` and `ArmPlatformLibMemory.c`.

use fstart_core::description::Range;

/// DRAM that belongs to TF-A, up to the first byte of [`super::HOB`]. Only the
/// buffers it shares with the non-secure world may be mapped.
pub const SECURE_DRAM_BASE: u64 = 0x8000_0000;
/// The buffer requests to TF-A's management mode (MM) are passed in.
pub const MM_BUFFER: Range = Range::new(0x8830_0000, 0x10_0000);
/// RAM set aside for the ACPI tables, right behind the HOB list.
pub const ACPI: Range = Range::new(super::HOB.base + super::HOB.size, 0x4_0000);
/// The SoC's peripherals: UARTs, watchdog, GIC, management doorbells.
pub const SOC: Range = Range::new(0x1000_0000_0000, 0x1_0200_0000);
/// SBSA generic watchdog control and refresh frames (`Gtdt.aslc`).
pub const WATCHDOG_CONTROL_BASE: u64 = 0x1000_027c_0000;
pub const WATCHDOG_REFRESH_BASE: u64 = 0x1000_027d_0000;

#[cfg(all(feature = "bundle-bl33", target_arch = "aarch64"))]
pub(super) mod map {
    use super::{MM_BUFFER, SOC};
    use crate::ac01::{
        BL33, HOB,
        hob::Handoff,
        pcie::{ROOT_COUNT, RootComplex},
    };
    use fstart_arch::aarch64::mmu::{
        ActiveMmu, Caches, El2, IdentityMap, MmuError, PageTable, ROOT_48BIT, Region, TablePool,
    };

    /// Fixed windows, DRAM banks, and two windows per PCIe root complex.
    const REGIONS: usize = 48;
    /// Each root complex's 4 TiB window takes 8 level 1 tables, DRAM one per
    /// 512 GiB, and every unaligned edge up to two more.
    pub const TABLES: usize = 192;

    pub type Mmu = ActiveMmu<'static, El2, REGIONS, ROOT_48BIT>;

    unsafe extern "C" {
        static mut _page_tables_start: [PageTable; TABLES];
    }

    /// Map what the stage needs to read TF-A's hand-off and report on it.
    ///
    /// # Safety
    ///
    /// Call once, first thing in the stage: the map takes the page tables.
    pub unsafe fn enable() -> Result<Mmu, MmuError> {
        // SAFETY: the linker reserves the pool, and only this call uses it.
        let pool = unsafe { TablePool::from_raw((&raw mut _page_tables_start).cast(), TABLES) };
        let regions = [
            Region::normal(HOB.base, HOB.size).no_execute(),
            Region::normal(BL33.base, BL33.size),
            Region::non_cacheable(MM_BUFFER.base, MM_BUFFER.size),
            Region::device(SOC.base, SOC.size),
        ];
        let map = IdentityMap::new(pool, &regions)?;
        // SAFETY: the map covers the stage, its stack and tables, and the
        // console. TF-A ran with caches on.
        unsafe { map.enable(Caches::Inherited) }
    }

    /// Map the RAM TF-A reported, except what [`enable`] already mapped.
    /// Executable: UEFI loads its applications there.
    pub fn add_ram(mmu: &mut Mmu, handoff: &Handoff) -> Result<(), MmuError> {
        for bank in handoff.usable_dram() {
            for part in bank.without(BL33) {
                // SAFETY: nothing uses RAM outside the BL33 window yet.
                unsafe { mmu.map(Region::normal(part.base, part.size)) }?;
            }
        }
        Ok(())
    }

    /// Map what the root complexes decode.
    pub fn add_pcie(mmu: &mut Mmu, roots: [RootComplex; ROOT_COUNT]) -> Result<(), MmuError> {
        for window in roots.into_iter().flat_map(RootComplex::decoded) {
            // SAFETY: nothing has touched PCIe yet.
            unsafe { mmu.map(Region::device(window.base, window.size)) }?;
        }
        Ok(())
    }
}
