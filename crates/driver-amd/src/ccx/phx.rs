// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Zen 4 cores of the Phoenix die (Phoenix, Phoenix2, Hawk Point):
//! which silicon the CPUID signature names, the AP release through the SMU's
//! thread-enable register and the per-thread init the CPU driver runs
//! ([`thread_init`], the hook of [`super::mp::Fam17hCpu::new`]).
//!
//! The init runs on every thread: the reset table
//! ([`super::tables::phx`]), the prefetchers, the miscellaneous MSRs, the
//! SoC's choices ([`Policy`]: AVIC, write-combining speculation, SVM, the
//! CPU watchdog, CC6 and the C-state I/O base), MCA, the CAC weights, the
//! name string. The steps that set MSRs every thread must agree on run on
//! each of them and leave the same values: a core's MSRs are written from
//! both of its threads.
use fstart_arch::x86::{
    cpu::msr::{Msr, MsrAccess},
    mp::{CpuIdentity, CpuVendor},
};
use tock_registers::interfaces::{ReadWriteable, Writeable};

use super::{
    brand,
    logical::{Id, LogicalId},
    msr::{self, CSTATE_BASE_ADDR, CSTATE_CONFIG, CstateBaseAddr, MsrUpdate, TW_CFG, TwCfg},
    pm::{self, CacWeights, Wdt},
    rs::{LsCfg, LsCfg3},
    table::{self, PlatformFlags},
    thread_launch::{self, ThreadEnable},
};
use crate::smn::{SmnAccess, SmnReg};
use crate::table::rmw;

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
    /// Models 70h-7Fh or for a base model that is none of the die's.
    pub const fn from_cpuid(signature: u32) -> Option<Self> {
        let cpu = CpuIdentity {
            vendor: CpuVendor::Amd,
            signature,
        };
        let silicon = match (cpu.family(), cpu.model(), signature & 0xf) {
            (0x19, 0x75, 2..) => Silicon::HawkPointA2,
            (0x19, 0x7c, _) => Silicon::HawkPoint2A0,
            (0x19, 0x78, _) => Silicon::Phoenix2A0,
            (0x19, 0x74, 2..) => Silicon::PhoenixA2,
            (0x19, 0x74, 1) => Silicon::PhoenixA1,
            (0x19, 0x74 | 0x70, _) => Silicon::PhoenixA0,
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

    /// The logical IDs the reset table is guarded by.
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

/// The logical family and revision bits of the Phoenix die.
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

/// The package (CPUID Fn8000_0001_EBX\[31:28\]).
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

/// The SMU's thread-enable register ([`crate::smu::THREAD_ENABLE`]): bit
/// `complex * 8 + core * threads + thread` of the logical numbers releases
/// that thread. No SMU message follows the write.
const THREAD_ENABLE: SmnReg<ThreadEnable::Register> =
    SmnReg::new(crate::smu::THREAD_ENABLE.address());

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

/// The SoC's choices for every thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// CC6 in CSTATE_CONFIG.
    pub cc6: bool,
    /// The I/O range the C-state requests use (`_CST`).
    pub cstate_io_base: u16,
    /// The CPU watchdog setting; `None` disarms it.
    pub wdt: Option<Wdt>,
    /// The two write-combining speculation bits (LS_CFG3\[30\], \[33\]),
    /// `None` keeps the reset value.
    pub wc_spec: Option<bool>,
    /// AVIC and x2AVIC (C001_10DD\[13\], \[18\]), `None` keeps the reset
    /// value.
    pub avic: Option<bool>,
    pub svm: Svm,
}

/// SVM as VM_CR has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Svm {
    /// EFER.SVME can be set (VM_CR.SvmDis clear).
    pub enable: bool,
    /// VM_CR.Lock with no key: SvmDis stays as it is until a reset.
    pub lock: bool,
}

/// What every thread runs, from what the BSP found.
pub struct Threads {
    pub logical_id: LogicalId,
    /// The weights the SMU reports, loaded on the first thread of each
    /// core ([`crate::smu::v13_0_4::read_cac_weights`]).
    pub cac_weights: Option<CacWeights>,
    /// The name string the SMU reports, for CPUID.
    pub name: brand::Name,
    /// MMIO_CFG_BASE: base and buses.
    pub ecam: (u64, u16),
    pub policy: Policy,
    /// CCP MMIO BAR (`0x13b1_02d8/dc` & `!0xf_ffff`) loaded into
    /// `PSP_ADDRESS` (`MSR 0xC001_10A2`) on every thread so APs can execute
    /// `RDRAND`/`RDSEED`, as the vendor firmware does.
    pub psp_addr: Option<u64>,
}

/// The prefetchers without L1 burst prefetch: L2_PREFETCH_CFG\[22\] off,
/// DC_CFG\[12\] and \[59\] on and \[55\], \[57\], \[58\], \[63\] off, the
/// stream, stride, region and up/down prefetchers left on. This record is
/// DC_CFG's only one: the four bits it clears are the ones the vendor
/// firmware's reset table sets on the first thread of a core first.
const PREFETCH: [MsrUpdate; 2] = [
    rmw(msr::BU_CFG3, 1 << 22, 0),
    rmw(
        msr::DC_CFG,
        (1 << 12) | (1 << 55) | (1 << 57) | (1 << 58) | (1 << 59) | (1 << 63),
        (1 << 12) | (1 << 59),
    ),
];

/// The miscellaneous MSRs, in the vendor firmware's order: FSRM and ERMS
/// on, RMSS off; behind the policy's AVIC and write-combining speculation,
/// the statistical correct predictor off and no pause delay.
const MISC: ([MsrUpdate; 3], [MsrUpdate; 2]) = (
    [
        rmw(Msr::new(0xc001_10df), 0, 1 << 36),
        rmw(Msr::new(0xc001_1002), 0, 1 << 9),
        rmw(msr::MCODE_CTL, 0, 1 << 15),
    ],
    [
        rmw(Msr::new(0xc001_102e), 0, 1 << 35),
        rmw(msr::DE_CFG, 0, 1 << 31),
    ],
);

tock_registers::register_bitfields![u64,
    /// MSR C001_10DD, 64 bits. Not publicly named.
    C00110dd [
        AVIC OFFSET(13) NUMBITS(1) [],
        X2AVIC OFFSET(18) NUMBITS(1) []
    ],
    /// Core::X86::Msr::VM_CR (MSR C001_0114), 64 bits.
    VmCr [
        /// SVM_LOCK: SVMDIS can no longer be written.
        LOCK OFFSET(3) NUMBITS(1) [],
        /// SVMDIS: EFER.SVME cannot be set.
        SVMDIS OFFSET(4) NUMBITS(1) []
    ]
];

/// [`msr::C001_10DD`], [`msr::LS_CFG`] and [`msr::LS_CFG3`] with their
/// fields.
const C001_10DD: Msr<C00110dd::Register> = Msr::new(msr::C001_10DD.index());
const LS_CFG: Msr<LsCfg::Register> = Msr::new(msr::LS_CFG.index());
const LS_CFG3: Msr<LsCfg3::Register> = Msr::new(msr::LS_CFG3.index());
const VM_CR: Msr<VmCr::Register> = Msr::new(0xc001_0114);
/// SVM_LOCK_KEY (MSR C001_0118): what unlocks VM_CR again; 0 is no key.
const SVM_LOCK_KEY: Msr = Msr::new(0xc001_0118);

/// The per-thread init on the executing thread, after its microcode. The
/// SMT siblings share some of the MSRs: one thread at a time. The
/// platform-guarded records of the reset table (x2APIC enable, the xAPIC
/// mode's CPUID x2APIC hide) are skipped: the threads stay in the xAPIC
/// mode they come out of reset in, as on the RS boards.
pub fn thread_init<M: MsrAccess>(threads: &Threads, cpu: &M) -> bool {
    let thread = super::rs::Thread::current(cpu);
    let policy = &threads.policy;
    table::apply_scoped(
        cpu,
        super::tables::phx::RECORDS,
        |scope| thread.in_scope(scope),
        &threads.logical_id,
        PlatformFlags(0),
    );
    msr::enable_ecam(cpu, threads.ecam.0, threads.ecam.1);
    // P0 is rewritten with its own value before the other MSRs; boost
    // stays as it is.
    pm::init_pstate(cpu, true);
    msr::apply(cpu, PREFETCH);
    msr::apply(cpu, MISC.0);
    if let Some(on) = policy.avic {
        let on = u64::from(on);
        cpu.reg(C001_10DD)
            .modify(C00110dd::AVIC.val(on) + C00110dd::X2AVIC.val(on));
    }
    if let Some(on) = policy.wc_spec {
        let on = u64::from(on);
        cpu.reg(LS_CFG).modify(LsCfg::WC_SPEC_RSVD::CLEAR);
        cpu.reg(LS_CFG3)
            .modify(LsCfg3::WC_SPEC0.val(on) + LsCfg3::WC_SPEC1.val(on));
    }
    msr::apply(cpu, MISC.1);
    cpu.reg(SVM_LOCK_KEY).set(0);
    cpu.reg(VM_CR).modify(
        VmCr::SVMDIS.val(u64::from(!policy.svm.enable)) + VmCr::LOCK.val(policy.svm.lock.into()),
    );
    pm::init_wdt(cpu, policy.wdt, None);
    super::mca::configure_banks(cpu);
    super::mca::mask_by_ip(cpu, &[super::mca::CS_V2]);
    if thread.primary() {
        if let Some(weights) = &threads.cac_weights {
            pm::write_cac_weights(cpu, weights);
        }
        cpu.reg(CSTATE_CONFIG).set(pm::cstate_cfg(policy.cc6));
    }
    cpu.reg(CSTATE_BASE_ADDR)
        .write(CstateBaseAddr::CSTATE_ADDR.val(policy.cstate_io_base.into()));
    cpu.reg(TW_CFG).modify(TwCfg::COMBINE_CR0_CD::SET);
    if let Some(bar) = threads.psp_addr {
        cpu.reg(msr::PSP_ADDRESS).set(bar);
    }
    brand::write(cpu, &threads.name);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures() {
        assert_eq!(
            Identity::from_cpuid(0x00a7_0f52).map(|i| i.silicon),
            Some(Silicon::HawkPointA2)
        );
        let phoenix = Identity::from_cpuid(0x00a7_0f41).unwrap();
        assert_eq!(phoenix.silicon, Silicon::PhoenixA1);
        assert!(phoenix.logical_id().cpu_is(logical::CPU, logical::ALL));
        assert!(
            phoenix
                .logical_id()
                .core_is(logical::CORE, logical::ZEN4_AX)
        );
        assert_eq!(
            Identity::from_cpuid(0x00a7_0f80).map(|i| i.silicon),
            Some(Silicon::Phoenix2A0)
        );
        // Picasso, Genoa.
        assert_eq!(Identity::from_cpuid(0x0081_0f81), None);
        assert_eq!(Identity::from_cpuid(0x00a1_0f11), None);
    }
}
