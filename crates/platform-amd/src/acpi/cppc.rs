// SPDX-License-Identifier: MIT OR Apache-2.0
//! AMD native FFH CPPC, independent of the SMU PCC ABI. The OS owns request
//! and enable MSRs. Publish only if all participating CPUs advertise the
//! MSRs and expose a coherent capability tuple (Linux msr-index.h).
use alloc::vec::Vec;
use fstart_acpi::{
    gas::{AccessSize, AddressSpace, GAS},
    processor::{CpcEntry, cpc_aml},
};
use fstart_arch::x86::cpu::amd::msr::{
    APERF, CPPC_ENABLE, CPPC_REQUEST, CppcCap1, CppcRequest, MPERF,
};
use tock_registers::LocalRegisterCopy;

/// ACPI 6.3 §8.4.7.1 `_CPC` revision 3 register indices (after NumEntries and
/// Revision).
fn entries(raw: u32, nominal_mhz: u32) -> Option<[CpcEntry; 21]> {
    let cap = LocalRegisterCopy::<u64, CppcCap1::Register>::new(u64::from(raw));
    let lowest = cap.read(CppcCap1::LOWEST_PERF) as u8;
    let efficient = cap.read(CppcCap1::LOWEST_NONLINEAR_PERF) as u8;
    let nominal = cap.read(CppcCap1::NOMINAL_PERF) as u8;
    let highest = cap.read(CppcCap1::HIGHEST_PERF) as u8;
    if raw == u32::MAX
        || nominal_mhz == 0
        || lowest == 0
        || lowest > efficient
        || efficient > nominal
        || nominal > highest
    {
        return None;
    }
    let ffh = |msr, width, bit| {
        CpcEntry::Register(GAS::new(
            AddressSpace::FunctionalFixedHardware,
            width,
            bit,
            AccessSize::Undefined,
            u64::from(msr),
        ))
    };
    let mut entries = [CpcEntry::none(); 21];
    for (i, value) in [highest, nominal, efficient, lowest]
        .into_iter()
        .enumerate()
    {
        entries[i] = CpcEntry::Integer(value.into());
    }
    entries[5] = ffh(
        CPPC_REQUEST.index(),
        8,
        CppcRequest::DESIRED_PERF.shift as u8,
    ); // DesiredPerformanceRegister
    entries[6] = ffh(CPPC_REQUEST.index(), 8, CppcRequest::MIN_PERF.shift as u8); // MinimumPerformanceRegister
    entries[7] = ffh(CPPC_REQUEST.index(), 8, CppcRequest::MAX_PERF.shift as u8); // MaximumPerformanceRegister
    entries[11] = ffh(MPERF.index(), 64, 0); // ReferencePerformanceCounterRegister (MPERF)
    entries[12] = ffh(APERF.index(), 64, 0); // DeliveredPerformanceCounterRegister (APERF)
    entries[14] = ffh(CPPC_ENABLE.index(), 1, 0); // CPPCEnableRegister
    entries[17] = ffh(CPPC_REQUEST.index(), 8, CppcRequest::EPP.shift as u8); // EnergyPerformancePreferenceRegister
    entries[18] = CpcEntry::Integer(nominal.into()); // ReferencePerformance
    // Linux amd_pstate requires non-zero LowestFrequency and NominalFrequency
    // (in MHz) with LowestFrequency <= LowestNonlinearFrequency <= NominalFrequency.
    // NominalFrequency is read from the BSP P0 MSR (uniform across a Turin
    // socket); LowestFrequency is linearly scaled from LowestPerformance /
    // NominalPerformance (verified on Turin with amd_pstate).
    let lowest_mhz = ((nominal_mhz * u32::from(lowest)) / u32::from(nominal)).max(1);
    entries[19] = CpcEntry::Integer(lowest_mhz); // LowestFrequency
    entries[20] = CpcEntry::Integer(nominal_mhz); // NominalFrequency
    Some(entries)
}

#[cfg(all(feature = "stage-runtime", target_os = "none"))]
#[inline]
pub(crate) fn aml(enabled: bool, cpus: &crate::mp::Cpus) -> impl Iterator<Item = Vec<u8>> {
    let aml = if enabled { collect(cpus) } else { None };
    if enabled && aml.is_none() {
        fstart_log::info!("CPPC: no coherent native FFH capabilities; omitting _CPC");
    }
    aml.unwrap_or_default().into_iter()
}

#[cfg(all(feature = "stage-runtime", target_os = "none"))]
fn collect(cpus: &crate::mp::Cpus) -> Option<Vec<Vec<u8>>> {
    use core::sync::atomic::{AtomicU32, Ordering};
    use fstart_arch::x86::{
        self,
        cpu::{
            amd::msr::nominal_p0_mhz_for_family,
            msr::{MsrAccess, NativeMsr},
        },
    };
    use tock_registers::interfaces::Readable;
    // SAFETY: ring 0; AMD Family 17h+ exposes P-state MSRs.
    let bsp_msr = unsafe { NativeMsr::new() };
    let nominal_mhz = nominal_p0_mhz_for_family(x86::family_model().0, &bsp_msr)?;
    let values: Vec<_> = cpus.apic_ids.iter().map(|_| AtomicU32::new(0)).collect();
    cpus.mp.scope(|scope| {
        scope.scatter(&|index| {
            let Some(value) = values.get(index as usize) else {
                return;
            };
            if x86::cpuid(0).0 >= 6
                && x86::cpuid(0x8000_0000).0 >= 0x8000_0008
                && x86::cpuid(0x8000_0008).1 & (1 << 27) != 0
                && x86::cpuid_count(6, 0).2 & 1 != 0
            {
                // SAFETY: both architectural MSR interfaces were advertised
                // by this CPU (CPPC and APERF/MPERF); no writes are made.
                let msr = unsafe { NativeMsr::new() };
                value.store(
                    msr.reg(fstart_arch::x86::cpu::amd::msr::CPPC_CAP1).get() as u32,
                    Ordering::Release,
                );
            }
        })
    });
    packages(
        values.iter().map(|value| value.load(Ordering::Acquire)),
        nominal_mhz,
    )
}

fn packages(caps: impl IntoIterator<Item = u32>, nominal_mhz: u32) -> Option<Vec<Vec<u8>>> {
    caps.into_iter()
        .map(|raw| entries(raw, nominal_mhz).map(|e| cpc_aml(3, &e)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ffh_has_per_cpu_levels_and_no_pcc() {
        let raw = u32::from_le_bytes([20, 70, 140, 180]);
        let e = entries(raw, 2800).unwrap();
        assert!(matches!(e[0], CpcEntry::Integer(180)));
        assert!(matches!(e[11], CpcEntry::Register(g) if g.address == 0xe7));
        assert!(matches!(e[12], CpcEntry::Register(g) if g.address == 0xe8));
        assert!(
            matches!(e[14], CpcEntry::Register(g) if g.address == u64::from(CPPC_ENABLE.index()))
        );
        assert!(
            matches!(e[17], CpcEntry::Register(g) if g.address == u64::from(CPPC_REQUEST.index()))
        );
        assert!(matches!(e[18], CpcEntry::Integer(140)));
        assert!(matches!(e[19], CpcEntry::Integer(400)));
        assert!(matches!(e[20], CpcEntry::Integer(2800)));
        assert!(
            e.iter()
                .all(|entry| !matches!(entry, CpcEntry::PccRegister { .. }))
        );
        assert!(cpc_aml(3, &e).windows(4).any(|name| name == b"_CPC"));
        assert!(entries(0, 2800).is_none());
        assert!(entries(raw, 0).is_none());
        assert!(entries(u32::MAX, 2800).is_none());
        assert!(entries(u32::from_le_bytes([80, 70, 140, 180]), 2800).is_none());
        let other = u32::from_le_bytes([20, 70, 140, 190]);
        let all = packages([raw, other], 2800).unwrap();
        assert_ne!(all[0], all[1]);
        assert!(packages([raw, 0, other], 2800).is_none());
    }
}
