// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Zen 4 cores of the Phoenix die (Phoenix, Phoenix2, Hawk Point):
//! which silicon the CPUID signature names (openSIL
//! `SocPhxLogicalRevisionTable`), the AP release through the SMU's
//! thread-enable register and the per-thread init the CPU driver runs
//! ([`thread_init`], the hook of [`super::mp::Fam17hCpu::new`]).
//!
//! The init is openSIL's `InitializeCcxAndLaunchAps` and `ApEntryPointInC`
//! (3mdeb `68ea1160`, as it ran on the Framework 16 lab unit) with its
//! default inputs, on every thread: the reset table
//! ([`super::tables::phx`]), the prefetchers, the miscellaneous MSRs, the
//! CPU watchdog off, MCA, the CAC weights, SVM, CC6 and the C-state I/O
//! base, the name string. openSIL runs the BSP-only steps once and copies
//! their MSRs to the APs (`ApMsrSyncListZen4`); every thread running them
//! leaves the same values.
use fstart_arch::x86::cpu::{
    amd::msr::PSTATE_0,
    msr::{Msr, MsrAccess},
};
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

use super::{
    brand,
    logical::{Id, LogicalId},
    msr::{self, CSTATE_BASE_ADDR, CSTATE_CONFIG, CstateBaseAddr, TW_CFG, TwCfg, update},
    pm::{self, CacWeights},
    table::{self, PlatformFlags},
    thread_launch::{self, ThreadEnable},
};
use crate::smn::{SmnAccess, SmnReg};

pub use super::thread_launch::{Launch, LaunchError};

/// A Family 19h Models 70h-7Fh silicon revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Silicon {
    PhoenixA0,
    PhoenixA1,
    PhoenixA2,
    Phoenix2A0,
    HawkPointA2,
    HawkPoint2A0,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub signature: u32,
    pub silicon: Silicon,
}
impl Identity {
    /// The silicon of CPUID(1).EAX `signature`, `None` outside Family 19h
    /// Models 70h-7Fh or for a base model openSIL doesn't know.
    pub const fn from_cpuid(signature: u32) -> Option<Self> {
        let family = (signature >> 8 & 0xf) + (signature >> 20 & 0xff);
        let (extended_model, model, stepping) =
            (signature >> 16 & 0xf, signature >> 4 & 0xf, signature & 0xf);
        if family != 0x19 || extended_model != 7 {
            return None;
        }
        let silicon = match (model, stepping) {
            (5, 2..) => Silicon::HawkPointA2,
            (0xc, _) => Silicon::HawkPoint2A0,
            (8, _) => Silicon::Phoenix2A0,
            (4, 2..) => Silicon::PhoenixA2,
            (4, 1) => Silicon::PhoenixA1,
            (4 | 0, _) => Silicon::PhoenixA0,
            _ => return None,
        };
        Some(Self { signature, silicon })
    }
    pub const fn name(&self) -> &'static str {
        match self.silicon {
            Silicon::PhoenixA0 => "Phoenix A0",
            Silicon::PhoenixA1 => "Phoenix A1",
            Silicon::PhoenixA2 => "Phoenix A2",
            Silicon::Phoenix2A0 => "Phoenix2 A0",
            Silicon::HawkPointA2 => "Hawk Point A2",
            Silicon::HawkPoint2A0 => "Hawk Point2 A0",
        }
    }

    /// The logical IDs the reset table is guarded by (openSIL
    /// `SocPhxLogicalRevisionTable`).
    pub const fn logical_id(&self) -> LogicalId {
        let (revision, core) = match self.silicon {
            Silicon::PhoenixA0 => (logical::PHX_A0, logical::ZEN4_A0),
            Silicon::PhoenixA1 => (logical::PHX_A1, logical::ZEN4_A1),
            Silicon::PhoenixA2 => (logical::PHX_A2, logical::ZEN4_A2),
            Silicon::Phoenix2A0 => (logical::PHX2_A0, logical::ZEN4_A0),
            Silicon::HawkPointA2 => (logical::HPT_A2, logical::ZEN4_A2),
            Silicon::HawkPoint2A0 => (logical::HPT2_A0, logical::ZEN4_A0),
        };
        LogicalId {
            cpu: Id {
                family: logical::CPU,
                revision,
            },
            core: Some(Id {
                family: logical::CORE,
                revision: core,
            }),
        }
    }
}

/// The logical family and revision bits of the Phoenix die (openSIL
/// `SilSocLogicalId.h`).
pub mod logical {
    /// `AMD_FAMILY_19_PHX`.
    pub const CPU: u32 = 0x2000;
    pub const PHX_A0: u32 = 0x1;
    pub const PHX_A1: u32 = 0x2;
    pub const PHX2_A0: u32 = 0x4;
    pub const PHX_A2: u32 = 0x8;
    pub const PHX_B0: u32 = 0x10;
    pub const PHX2_B0: u32 = 0x40;
    pub const HPT_A2: u32 = 0x80;
    pub const HPT2_A0: u32 = 0x100;
    /// `AMD_REV_F19_PHX_PHX2_HPT_HPT2_ALL`.
    pub const ALL: u32 = PHX_A0 | PHX_A1 | PHX2_A0 | PHX_A2 | PHX_B0 | PHX2_B0 | HPT_A2 | HPT2_A0;
    /// `AMD_CORE_FAMILY_19_ZEN4`.
    pub const CORE: u32 = 0x3;
    pub const ZEN4_A0: u32 = 0x100;
    pub const ZEN4_A1: u32 = 0x200;
    pub const ZEN4_A2: u32 = 0x400;
    pub const ZEN4_AX: u32 = ZEN4_A0 | ZEN4_A1 | ZEN4_A2;
}

/// The package (CPUID Fn8000_0001_EBX\[31:28\], openSIL `ZEN4_PKG_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Package {
    Am5,
    Fp8,
    Fp7,
    Fp7r2,
}
impl Package {
    pub const fn from_cpuid(ebx: u32) -> Option<Self> {
        Some(match ebx >> 28 {
            0 => Self::Am5,
            1 => Self::Fp8,
            4 => Self::Fp7,
            5 => Self::Fp7r2,
            _ => return None,
        })
    }
    /// The executing CPU's.
    pub fn current() -> Option<Self> {
        Self::from_cpuid(fstart_arch::x86::cpuid(0x8000_0001).1)
    }
}

/// The SMU's thread-enable register: bit `complex * 8 + core * threads +
/// thread` of the logical numbers releases that thread (openSIL
/// `CcxLaunchThreadPhx`). No SMU message follows the write.
pub const THREAD_ENABLE: SmnReg<ThreadEnable::Register> = SmnReg::new(0x0005_a818);

/// Every AP of `map` (the APOB's, [`crate::apob::phx::core_map`]) in
/// release order: logical complex, core, thread.
pub fn launch_order<const N: usize>(
    map: &crate::apob::phx::CoreMap,
) -> Result<heapless::Vec<Launch, N>, LaunchError> {
    thread_launch::order(map, 8)
}

/// Release one AP.
pub fn release(smn: &impl SmnAccess, ap: Launch) -> bool {
    ap.ccd == 0 && thread_launch::release(smn, THREAD_ENABLE, ap.bit)
}

/// What every thread runs, from what the BSP found.
pub struct Threads {
    pub logical_id: LogicalId,
    /// The weights the SMU reports, loaded on the first thread of each
    /// core ([`crate::smu::v13_0_4::read_cac_weights`]).
    pub cac_weights: Option<CacWeights>,
    /// The name string the SMU reports, for CPUID.
    pub name: Option<brand::Name>,
    /// MMIO_CFG_BASE: base and buses.
    pub ecam: (u64, u16),
    /// CC6 in CSTATE_CONFIG (openSIL `AmdCc6Ctrl`, default on).
    pub cc6: bool,
    /// The I/O range the C-state requests use (`_CST`, openSIL 813h).
    pub cstate_io_base: u16,
    /// CCP MMIO BAR (`0x13b1_02d8/dc` & `!0xf_ffff`) loaded into
    /// `PSP_ADDRESS` (`MSR 0xC001_10A2`) on every thread so APs can execute
    /// `RDRAND`/`RDSEED` (vendor `AmdPspDxeV2Phx` `0x0d40`).
    pub psp_addr: Option<u64>,
}

/// DC_CFG (Core::X86::Msr::DC_CFG) and L2_PREFETCH_CFG.
const DC_CFG: u32 = 0xc001_1022;
const L2_PREFETCH_CFG: u32 = 0xc001_102b;
/// openSIL `Zen4CcxPrefetcher` without L1 burst prefetch (its default):
/// L2_PREFETCH_CFG\[22\] off, DC_CFG\[12\] and \[59\] on and \[55\], \[57\],
/// \[58\], \[63\] off, the stream, stride, region and up/down prefetchers
/// left on. On the lab unit DC_CFG went from 0x8680000401500000 (the reset
/// table's \[63\], \[58\], \[57\], \[55\]) to 0x0800000401501000.
const PREFETCH: [msr::MsrUpdate; 2] = [
    update(L2_PREFETCH_CFG, 1 << 22, 0),
    update(
        DC_CFG,
        (1 << 12) | (1 << 55) | (1 << 57) | (1 << 58) | (1 << 59) | (1 << 63),
        (1 << 12) | (1 << 59),
    ),
];

/// openSIL `CcxSetMiscMsrs` with its default inputs (FSRM and ERMS on,
/// RMSS, AVIC, x2AVIC and the statistical correct predictor off,
/// `DisableWcSpecConfig` 1, `AmdCpuPauseDelay` 0); the inputs left at 0xff
/// write nothing.
const MISC: [msr::MsrUpdate; 8] = [
    update(0xc001_10df, 0, 1 << 36),
    update(0xc001_1002, 0, 1 << 9),
    update(0xc001_1000, 0, 1 << 15),
    update(0xc001_10dd, (1 << 13) | (1 << 18), 0),
    update(0xc001_1020, 1 << 53, 0),
    update(0xc001_10e5, 0, (1 << 30) | (1 << 33)),
    update(0xc001_102e, 0, 1 << 35),
    // DE_CFG.
    update(0xc001_1029, 0, 1 << 31),
];

/// VM_CR and SVM_LOCK_KEY: openSIL `CcxInitSvm` with SVM enabled and
/// locked (its defaults): the key 0, VM_CR.SvmDis clear, VM_CR.Lock set.
const SVM_LOCK_KEY: u32 = 0xc001_0118;
const VM_CR: Msr = Msr::new(0xc001_0114);
const VM_CR_LOCK: u64 = 1 << 3;
const VM_CR_SVMDIS: u64 = 1 << 4;

/// The per-thread init on the executing thread, after its microcode. The
/// SMT siblings share some of the MSRs: one thread at a time. The
/// platform-guarded records of the reset table (x2APIC enable, the xAPIC
/// mode's CPUID x2APIC hide) are skipped: the threads stay in the xAPIC
/// mode they come out of reset in, as on the RS boards.
pub fn thread_init<M: MsrAccess>(threads: &Threads, cpu: &M) -> bool {
    let thread = super::rs::Thread::current(cpu);
    table::apply_scoped(
        cpu,
        super::tables::phx::RECORDS,
        |scope| thread.in_scope(scope),
        &threads.logical_id,
        PlatformFlags(0),
    );
    msr::enable_ecam(cpu, threads.ecam.0, threads.ecam.1);
    // Rewrite P0, as CcxSetMiscMsrs does first.
    cpu.reg(PSTATE_0).set(cpu.reg(PSTATE_0).get());
    msr::apply(cpu, PREFETCH);
    msr::apply(cpu, MISC);
    cpu.write(SVM_LOCK_KEY, 0);
    let vm_cr = cpu.reg(VM_CR);
    vm_cr.set((vm_cr.get() & !VM_CR_SVMDIS) | VM_CR_LOCK);
    // AmdCpuWdtEn is off: disarm.
    pm::init_wdt(cpu, None, None);
    super::mca::configure_banks(cpu);
    super::mca::mask_by_ip(cpu, &[super::mca::CS_V2]);
    if thread.primary() {
        if let Some(weights) = &threads.cac_weights {
            pm::write_cac_weights(cpu, weights);
        }
        cpu.reg(CSTATE_CONFIG).set(pm::cstate_cfg(threads.cc6));
    }
    cpu.reg(CSTATE_BASE_ADDR)
        .write(CstateBaseAddr::CSTATE_ADDR.val(threads.cstate_io_base.into()));
    cpu.reg(TW_CFG).modify(TwCfg::COMBINE_CR0_CD::SET);
    if let Some(bar) = threads.psp_addr {
        cpu.reg(msr::PSP_ADDRESS).set(bar);
    }
    if let Some(name) = &threads.name {
        brand::write(cpu, name);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures() {
        // The GMKtec K11's Ryzen 9 8945HS.
        assert_eq!(
            Identity::from_cpuid(0x00a7_0f52).map(|i| i.silicon),
            Some(Silicon::HawkPointA2)
        );
        // The Framework 16 lab unit's Ryzen 7 7840HS.
        let fw16 = Identity::from_cpuid(0x00a7_0f41).unwrap();
        assert_eq!(fw16.silicon, Silicon::PhoenixA1);
        assert!(fw16.logical_id().cpu_is(logical::CPU, logical::ALL));
        assert!(fw16.logical_id().core_is(logical::CORE, logical::ZEN4_AX));
        assert_eq!(
            Identity::from_cpuid(0x00a7_0f80).map(|i| i.silicon),
            Some(Silicon::Phoenix2A0)
        );
        // Picasso, Genoa.
        assert_eq!(Identity::from_cpuid(0x0081_0f81), None);
        assert_eq!(Identity::from_cpuid(0x00a1_0f11), None);
    }
}
