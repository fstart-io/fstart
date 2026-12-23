// SPDX-License-Identifier: MIT OR Apache-2.0
//! CPPC through the shared memory of SMU V11, for the SoCs of an I/O die.
extern crate alloc;
use super::cores::apic_ids;
use crate::memory::dma_alloc;
use crate::silicon::hw::{Pci, Smu};
use crate::silicon::{Cppc, Ctx};
use alloc::vec::Vec;
use fstart_arch::x86::mp::MpHandle;
use fstart_driver_amd::apob::ccx::CoreMap;
use fstart_driver_amd::nbio::Nbio;
use fstart_driver_amd::smu::v11::{self, FeaturePolicy};

/// CPPC as AmdAcpiDxe and the CCX PCCT service set it up after CCX done:
/// query each socket's SMU (`CppcGetInfo`); initialize one 64 KiB PCC
/// region per enabled controller with its own signature, doorbell and local
/// PPTable slot map. One aligned MTRR extent makes every region uncached
/// on all threads. A failed controller is not advertised.
pub(crate) fn publish<V: super::Variant, S>(
    ctx: &Ctx<S>,
    smus: &[Smu],
    nbios: &[Nbio<Pci>],
    maps: &[CoreMap],
    mp: &MpHandle,
) -> Result<Vec<Cppc>, &'static str> {
    use fstart_arch::x86::mtrr;
    use fstart_driver_amd::smu::v11::cppc::{REGION_SIZE, signature};

    let generation = V::SILICON;
    if !FeaturePolicy::default().cppc {
        return Ok(Vec::new());
    }
    // A socket's SMU serves only that socket's PPTable CPPC map. Never
    // append another socket's CPUs to a region initialized only by SMU0.
    let controllers: Vec<_> = smus
        .iter()
        .enumerate()
        .filter_map(|(socket, smu)| {
            let info = v11::cppc_info(smu).ok()?;
            if !info.enabled() {
                return None;
            }
            let map = maps.get(socket)?;
            let bar = nbios
                .iter()
                .zip(&ctx.topology.root_bridges)
                .filter(|(_, rb)| usize::from(rb.socket) == socket)
                .find_map(|(nbio, _)| nbio.smu_bar())?;
            Some((socket as u8, smu, map, bar, info))
        })
        .collect();
    if controllers.is_empty() {
        return Ok(Vec::new());
    }
    // Cover adjacent per-controller regions with one power-of-two MTRR,
    // rather than consuming a variable MTRR for every socket.
    let size = REGION_SIZE * controllers.len().next_power_of_two() as u64;
    let index = (0..unsafe { mtrr::variable_count() })
        .find(|&i| !mtrr::is_valid_mask(unsafe { mtrr::read_variable(i) }.1));
    let Some(index) = index else {
        fstart_log::warn!("cppc: no free variable MTRR");
        return Ok(Vec::new());
    };
    let region = dma_alloc(size as usize, size as usize)?;
    let base = region.as_ptr() as u64;
    // SAFETY: all CPUs are firmware-owned and parked; this fresh allocation
    // is reserved through handoff and aligned for the single MTRR extent.
    let uncached = || unsafe {
        fstart_arch::x86::writeback_invalidate_caches();
        mtrr::disable_cache();
        mtrr::set_variable(index, base, size, 0);
        mtrr::enable_cache();
    };
    mp.scope(|s| s.broadcast(&uncached));
    uncached();
    let mut channels = Vec::new();
    for (physical, (socket, smu, map, smu_bar, info)) in controllers.into_iter().enumerate() {
        let base = base + physical as u64 * REGION_SIZE;
        let subspace = channels.len() as u8;
        // SAFETY: the header belongs to this fresh, uncached PCC region.
        unsafe { fstart_core::mmio::write32(base as *mut u32, signature(subspace)) };
        if v11::cppc_set_table(smu, base).is_err() {
            fstart_log::warn!("cppc: socket {} table initialization failed", socket);
            continue;
        }
        let (lowest_mhz, nominal_mhz) = v11::cppc_frequencies(smu, generation).unwrap_or((0, 0));
        let slots = apic_ids(generation, socket, map).map(u32::from).collect();
        fstart_log::info!(
            "cppc: socket {} subspace {} PCC {:#x} MTRR {} revision {} mask {:#x} {}-{} MHz",
            socket,
            subspace,
            base,
            index,
            info.revision,
            info.supported,
            lowest_mhz,
            nominal_mhz
        );
        channels.push(Cppc {
            base,
            smu_bar,
            info,
            lowest_mhz,
            nominal_mhz,
            slots,
        });
    }
    Ok(channels)
}
