// SPDX-License-Identifier: MIT OR Apache-2.0
//! Zeppelin CCX initialization (AmdCcxZenZpPei/Dxe, sp4r2 CCX_ZP).
use super::{
    self as ccx, CacWeights, Ccx, Error, Inputs, L3Owner, Mca, Thread,
    cache::CacheControl,
    msr::{self, DpmCfg, MsrUpdate},
};
use crate::cpu::Revision;
use fstart_arch::x86::cpu::msr::MsrAccess;

const CCX: Ccx = Ccx {
    mca: Mca {
        // MISC1 of banks 15 and 16.
        banks: 17..=u8::MAX,
        no_misc0: 15..=16,
        // LS SystemReadDataErrorT0/T1.
        ctl_masks: &[(0, (1 << 9) | (1 << 10))],
        l3_banks: 7..=14,
        l3_owner: L3Owner::DiePrimary,
    },
    // ACPI C-state control I/O (vendor DXE PCD 0x14d).
    cstate_io_base: 0x813,
    // Enabled, 2047 * 1.31 ms.
    watchdog: Some(0x9),
    dpm_cfg: DpmCfg::CFG_LOCKED::SET.value,
    tail: &[],
};

pub fn msr_table(revision: Revision, thread: Thread) -> impl Iterator<Item = MsrUpdate> {
    use crate::ccx::{logical::LogicalId, table::PlatformFlags, topology::Scope};
    let ids = LogicalId::of(revision);
    crate::ccx::tables::zp::RECORDS
        .iter()
        .filter(move |r| {
            r.applies(&ids, PlatformFlags(0))
                && match r.scope {
                    Scope::Thread => true,
                    Scope::Core => thread.core_primary(),
                    Scope::Complex => thread.complex_primary(),
                    Scope::Die | Scope::Socket | Scope::Bsp => false,
                }
        })
        .map(|r| msr::update(r.msr, r.clear, r.set))
}

/// The BSP, before MP init.
pub fn bsp_init(cpu: &impl MsrAccess, revision: Revision, thread: Thread) {
    msr::apply(cpu, msr_table(revision, thread));
}

pub const DIES_PER_SOCKET: usize = 4;

/// What every CPU needs that only the BSP can read through SMN.
#[derive(Debug, Clone, Copy)]
pub struct CpuPolicy {
    pub revision: Revision,
    /// PSP MMIO base of each die of the socket, 0 if not enabled
    /// ([`crate::psp::bars`]).
    pub psp_bars: [u32; DIES_PER_SOCKET],
    /// MMCONFIG base and bus count: the APs start with its reset value.
    pub ecam: (u64, u16),
    pub cac_weights: Option<CacWeights>,
    pub name: Option<ccx::brand::Name>,
    pub memory_encryption: bool,
}

/// `zeppelin_native_cpu_init`: every CPU, BSP included, after its microcode
/// update. The SMT siblings share some of the MSRs, so the platform must not
/// run this in parallel on two CPUs.
pub fn cpu_init(
    cpu: &(impl MsrAccess + CacheControl),
    policy: &CpuPolicy,
    thread: Thread,
) -> Result<(), Error> {
    let inputs = Inputs {
        // RDRAND needs the PSP MMIO base of the core's own die.
        psp_bar: policy
            .psp_bars
            .get(usize::from(thread.die()))
            .filter(|&&bar| bar != 0)
            .map(|&bar| bar.into()),
        cac_weights: policy.cac_weights.as_ref(),
        name: policy.name.as_ref(),
        memory_encryption: policy.memory_encryption,
        ecam: policy.ecam,
    };
    ccx::cpu_init(
        cpu,
        &CCX,
        thread,
        &inputs,
        msr_table(policy.revision, thread),
    )
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::ccx::{
        cache::testing::{DISABLE, ENABLE, FLUSH},
        msr::{
            CSTATE_BASE_ADDR, CSTATE_CONFIG, DPM_CFG, DPM_WAC_DATA, PSP_ADDRESS, mca_config,
            mca_ctl_mask, mca_misc0,
        },
    };
    use core::cell::RefCell;
    use fstart_arch::x86::cpu::{
        amd::msr::{MMIO_CFG_BASE, SYSCFG},
        msr::{MCG_CAP, testing::MsrSpace},
    };
    use std::vec::Vec;

    type Cpu = RefCell<MsrSpace>;
    fn cpu(values: impl IntoIterator<Item = (u32, u64)>) -> Cpu {
        MsrSpace::new(values)
    }
    fn written(cpu: &Cpu, index: u32) -> bool {
        cpu.borrow().written(index)
    }
    fn get(cpu: &Cpu, index: u32) -> u64 {
        cpu.borrow().get(index)
    }

    #[test]
    fn table_scope_and_revision_filtering() {
        let cpu = cpu([]);
        bsp_init(&cpu, Revision::ZpB2, Thread::from_cpuid(1 << 24, 1 << 8));
        assert_eq!(cpu.borrow().writes.len(), 3);
        let cpu = self::cpu([]);
        let thread = Thread::from_cpuid(0x18 << 24, 1 << 8);
        assert!(thread.complex_primary() && thread.core_primary() && thread.die() == 1);
        bsp_init(&cpu, Revision::ZpB2, thread);
        let ids = crate::ccx::logical::LogicalId::of(Revision::ZpB2);
        let applicable = crate::ccx::tables::zp::RECORDS
            .iter()
            .filter(|r| r.applies(&ids, crate::ccx::table::PlatformFlags(0)))
            .count();
        assert_eq!(cpu.borrow().writes.len(), applicable);
        assert_eq!(get(&cpu, 0xc0011093), 0x480060);
        assert_eq!(get(&cpu, 0xc0011097), 0xff6);
    }

    #[test]
    fn cpu_init_uses_die_psp_bar_cac_weights_and_mca_geometry() {
        let cpu = self::cpu([
            (MCG_CAP.index(), 23),
            (SYSCFG.index(), (1 << 21) | (1 << 23)),
            (DPM_CFG.index(), 0x5),
            (mca_config(2).index(), 0b111 | (1 << 33)),
            (mca_misc0(15).index(), 0xff00_0001),
        ]);
        let policy = CpuPolicy {
            revision: Revision::ZpB2,
            psp_bars: [0xe010_0000, 0xd010_0000, 0, 0],
            ecam: (0xf000_0000, 128),
            cac_weights: Some(core::array::from_fn(|i| i as u64 * 3)),
            name: Some(*b"AMD EPYC 3151 4-Core Processor\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0"),
            memory_encryption: true,
        };
        cpu_init(&cpu, &policy, Thread::from_cpuid(0x10 << 24, 1 << 8)).unwrap();
        assert_eq!(get(&cpu, PSP_ADDRESS.index()), 0xd010_0000);
        assert_eq!(get(&cpu, MMIO_CFG_BASE.index()), 0xf000_001d);
        assert_eq!(get(&cpu, SYSCFG.index()), 1 << 21 | 1 << 22 | 1 << 23);
        assert_eq!(get(&cpu, 0xc001_0030), u64::from_le_bytes(*b"AMD EPYC"));
        let cache: Vec<_> = cpu
            .borrow()
            .writes
            .iter()
            .copied()
            .filter(|&op| [DISABLE, FLUSH, ENABLE].contains(&op))
            .collect();
        assert_eq!(cache, [DISABLE, FLUSH, ENABLE]);
        assert_eq!(
            get(&cpu, mca_config(2).index()),
            0b111 | (1 << 32) | (1 << 34)
        );
        assert_eq!(get(&cpu, mca_misc0(15).index()), 0xff00_0001);
        assert!(written(&cpu, mca_ctl_mask(14).index()));
        assert_eq!(get(&cpu, DPM_CFG.index()), 0x5 | (1 << 63));
        let weights: Vec<_> = cpu
            .borrow()
            .writes
            .iter()
            .filter(|&&(i, _)| i == DPM_WAC_DATA.index())
            .map(|&(_, v)| v)
            .collect();
        assert_eq!(weights, policy.cac_weights.unwrap());

        let cpu = self::cpu([
            (MCG_CAP.index(), 23),
            (SYSCFG.index(), (1 << 21) | (1 << 22)),
        ]);
        let policy = CpuPolicy {
            psp_bars: [0; DIES_PER_SOCKET],
            ecam: (0xf000_0000, 128),
            ..policy
        };
        cpu_init(&cpu, &policy, Thread::from_cpuid(0x3 << 24, 1 << 8)).unwrap();
        assert!(!written(&cpu, PSP_ADDRESS.index()));
        assert!(!cpu.borrow().writes.contains(&DISABLE));
        assert!(!written(&cpu, DPM_WAC_DATA.index()) && !written(&cpu, CSTATE_CONFIG.index()));
        assert!(!written(&cpu, mca_ctl_mask(14).index()));
        assert_eq!(get(&cpu, CSTATE_BASE_ADDR.index()), 0x813);

        let cpu = self::cpu([(MCG_CAP.index(), 16)]);
        assert_eq!(
            cpu_init(&cpu, &policy, Thread::from_cpuid(0, 1 << 8)),
            Err(Error::McaBanks(16))
        );
        assert!(cpu.borrow().writes.is_empty());
    }
}
