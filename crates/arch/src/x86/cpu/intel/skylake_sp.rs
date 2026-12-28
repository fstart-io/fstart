// SPDX-License-Identifier: MIT OR Apache-2.0
//! Skylake-SP processors: what the FSP leaves for the firmware to do on
//! every thread.

use super::{
    common_power::MISC_ENABLE,
    feature_control, microcode,
    skylake::{self, PicMessageControl},
    smm::SmmCpu,
    smrr::SmrrPair,
};
use crate::x86::cpu::msr::{Msr, MsrAccess, NativeMsr};
use crate::x86::mp::{CpuDriver, CpuIdMatch, CpuVendor};
use fstart_smm::X86SaveStateFormat;
use tock_registers::{
    interfaces::{ReadWriteable, Readable},
    register_bitfields,
};

register_bitfields![u64,
    /// `MSR_PKG_CST_CONFIG_CONTROL` (0xe2), of each core.
    PackageCState [
        /// The deepest package C-state.
        LIMIT OFFSET(0) NUMBITS(4) [
            Unlimited = 7
        ],
        /// Reads of the ACPI C-state ports act as `MWAIT`.
        IO_MWAIT OFFSET(10) NUMBITS(1) [],
        LOCK OFFSET(15) NUMBITS(1) []
    ],
    /// `MSR_MISC_PWR_MGMT` (0x1aa), of the package.
    PowerManagement [
        /// Offer hardware P-states in CPUID.
        HARDWARE_PSTATES OFFSET(6) NUMBITS(1) [],
        /// Offer their energy preference in CPUID.
        ENERGY_PREFERENCE OFFSET(12) NUMBITS(1) [],
        LOCK OFFSET(13) NUMBITS(1) [],
        THERMAL_INTERRUPT_LOCK OFFSET(22) NUMBITS(1) []
    ],
    /// `MSR_POWER_CTL` (0x1fc), of the package.
    PowerControl [
        BIT2 OFFSET(2) NUMBITS(1) [],
        /// `IA32_ENERGY_PERF_BIAS` exists.
        ENERGY_BIAS OFFSET(18) NUMBITS(1) [],
        DYNAMIC_SWITCHING OFFSET(24) NUMBITS(1) [],
        PROCHOT_LOCK OFFSET(27) NUMBITS(1) [],
        IGNORE_IIO_LTR OFFSET(29) NUMBITS(1) []
    ],
    /// `MSR_PKG_POWER_LIMIT` (0x610), of the package, in 1/8 W. The short
    /// limit; the sustained one is at reset what the processor is specified
    /// for.
    PowerLimit [
        SUSTAINED OFFSET(0) NUMBITS(15) [],
        SHORT OFFSET(32) NUMBITS(15) [],
        SHORT_ENABLE OFFSET(47) NUMBITS(1) [],
        SHORT_CLAMP OFFSET(48) NUMBITS(1) [],
        /// The averaging window is 2 to this power, in units of 1/1024 s.
        SHORT_WINDOW OFFSET(49) NUMBITS(5) [],
        SHORT_WINDOW_FRACTION OFFSET(54) NUMBITS(2) [],
        LOCK OFFSET(63) NUMBITS(1) []
    ],
    /// `MSR_ENERGY_PERF_BIAS_CONFIG` (0xa01), of the package: when it changes
    /// its energy bias by itself (`DYNAMIC_SWITCHING`).
    BiasConfig [
        /// 0 is balanced.
        WORKLOAD OFFSET(0) NUMBITS(3) [],
        ALTERNATE_BIAS OFFSET(3) NUMBITS(4) [],
        /// Shares of the averaging window spent at the highest P-state above
        /// and below which the package changes its bias.
        P0_TIME_HIGH OFFSET(12) NUMBITS(6) [],
        P0_TIME_LOW OFFSET(18) NUMBITS(6) [],
        AVERAGING_WINDOW OFFSET(24) NUMBITS(8) []
    ],
    /// `MSR_DRAM_POWER_LIMIT` (0x618), of the package.
    MemoryPowerLimit [
        ENABLE OFFSET(15) NUMBITS(1) [],
        LOCK OFFSET(31) NUMBITS(1) []
    ],
    /// Bit 31 of the package's registers that only have a lock here.
    Locked [ LOCK OFFSET(31) NUMBITS(1) [] ]
];
const PACKAGE_C_STATE: Msr<PackageCState::Register> = Msr::new(0xe2);
const POWER_MANAGEMENT: Msr<PowerManagement::Register> = Msr::new(0x1aa);
const POWER_CONTROL: Msr<PowerControl::Register> = Msr::new(0x1fc);
const POWER_LIMIT: Msr<PowerLimit::Register> = Msr::new(0x610);
const BIAS_CONFIG: Msr<BiasConfig::Register> = Msr::new(0xa01);
const MEMORY_POWER_LIMIT: Msr<MemoryPowerLimit::Register> = Msr::new(0x618);
/// `MSR_VR_CURRENT_CONFIG`, `MSR_CONFIG_TDP_CONTROL` and
/// `MSR_TURBO_ACTIVATION_RATIO`.
const LOCKED: [Msr<Locked::Register>; 3] = [Msr::new(0x601), Msr::new(0x64b), Msr::new(0x64c)];
const MISC: Msr<MISC_ENABLE::Register> = Msr::new(0x1a0);

const CPU_IDS: &[CpuIdMatch] = &[CpuIdMatch {
    vendor: CpuVendor::Intel,
    signature: 0x5_0654,
    mask: CpuIdMatch::EXACT_MASK,
}];

pub struct SkylakeSpCpuDriver {
    /// The microcode blob, which stays mapped through MP init.
    microcode: Option<&'static [u8]>,
    /// Populated sockets.
    packages: u16,
}

impl SkylakeSpCpuDriver {
    #[must_use]
    pub const fn new(microcode: Option<&'static [u8]>, packages: u16) -> Self {
        Self {
            microcode,
            packages,
        }
    }
}

/// Let the OS choose the balance of power and performance, and lock the limits
/// it is not to move. Run on one thread of each package.
fn initialize_package(cpu: &impl MsrAccess) {
    cpu.reg(POWER_CONTROL).modify(
        PowerControl::BIT2::CLEAR
            + PowerControl::ENERGY_BIAS::SET
            + PowerControl::DYNAMIC_SWITCHING::SET
            + PowerControl::PROCHOT_LOCK::SET
            + PowerControl::IGNORE_IIO_LTR::SET,
    );
    let management = cpu.reg(POWER_MANAGEMENT);
    if !management.is_set(PowerManagement::LOCK) {
        management.modify(
            PowerManagement::HARDWARE_PSTATES::SET
                + PowerManagement::ENERGY_PREFERENCE::SET
                + PowerManagement::LOCK::SET
                + PowerManagement::THERMAL_INTERRUPT_LOCK::SET,
        );
    }
    skylake::set_balanced_energy_bias(cpu);
    cpu.reg(BIAS_CONFIG).modify(
        BiasConfig::WORKLOAD.val(0)
            + BiasConfig::ALTERNATE_BIAS.val(7)
            + BiasConfig::P0_TIME_HIGH.val(58)
            + BiasConfig::P0_TIME_LOW.val(35)
            + BiasConfig::AVERAGING_WINDOW.val(23),
    );
    // A fifth more than the sustained power for 2 ms, as the power control
    // unit's own limit.
    let limit = cpu.reg(POWER_LIMIT);
    if !limit.is_set(PowerLimit::LOCK) {
        limit.modify(
            PowerLimit::SHORT.val(limit.read(PowerLimit::SUSTAINED) * 6 / 5)
                + PowerLimit::SHORT_ENABLE::SET
                + PowerLimit::SHORT_CLAMP::SET
                + PowerLimit::SHORT_WINDOW.val(1)
                + PowerLimit::SHORT_WINDOW_FRACTION.val(0),
        );
    }
    // Nobody tells the package what the modules draw at a given load, so it
    // could not keep to a limit.
    let memory = cpu.reg(MEMORY_POWER_LIMIT);
    if !memory.is_set(MemoryPowerLimit::LOCK) {
        memory.modify(MemoryPowerLimit::ENABLE::CLEAR + MemoryPowerLimit::LOCK::SET);
    }
    for register in LOCKED {
        let register = cpu.reg(register);
        if !register.is_set(Locked::LOCK) {
            register.modify(Locked::LOCK::SET);
        }
    }
}

impl CpuDriver for SkylakeSpCpuDriver {
    fn name(&self) -> &'static str {
        "Intel Skylake-SP"
    }

    /// The sockets of a system have the same processor.
    fn logical_cpu_count(&self) -> Option<u16> {
        skylake::package_threads()?.checked_mul(self.packages)
    }

    fn id_table(&self) -> &'static [CpuIdMatch] {
        CPU_IDS
    }

    fn update_microcode(&self) {
        // The FIT gave each socket's bootstrap processor its microcode.
        if let Some(blob) = self.microcode {
            // SAFETY: the blob is part of the image in flash, which stays
            // mapped throughout MP init.
            unsafe { microcode::update_current_cpu_logged(blob) };
        }
    }

    fn init_cpu(&self) {
        // SAFETY: `id_table` matched a Skylake-SP, which has these MSRs.
        let cpu = unsafe { NativeMsr::new() };
        skylake::enable_machine_checks(&cpu);
        cpu.reg(MISC).modify(
            MISC_ENABLE::FAST_STRINGS::SET
                + MISC_ENABLE::TM1::SET
                + MISC_ENABLE::EIST::SET
                + MISC_ENABLE::TURBO_DISABLE::CLEAR,
        );
        // The interrupt router learns from these messages which kind of
        // destination an OS uses; without them it misroutes x2APIC clusters.
        cpu.reg(skylake::PIC_MESSAGE_CONTROL)
            .modify(PicMessageControl::TPR_UPDATES_DISABLE::CLEAR);
        // One thread writes what a core shares: a write that finds it locked
        // faults.
        if skylake::primary_thread() {
            let c_state = cpu.reg(PACKAGE_C_STATE);
            if !c_state.is_set(PackageCState::LOCK) {
                c_state.modify(
                    PackageCState::LIMIT::Unlimited
                        + PackageCState::IO_MWAIT::SET
                        + PackageCState::LOCK::SET,
                );
            }
            skylake::lock_aes(&cpu);
        }
        if skylake::first_in_package() {
            initialize_package(&cpu);
        }
        // SAFETY: an Intel processor; the extra bit is there if it reports
        // local machine checks.
        unsafe { feature_control::enable_and_lock(feature_control::local_machine_check(&cpu)) };
    }
}

impl SmmCpu for SkylakeSpCpuDriver {
    fn smm_save_state_format(&self) -> X86SaveStateFormat {
        X86SaveStateFormat::IntelEm64t
    }

    fn smrr_pair(&self) -> Option<SmrrPair> {
        Some(SmrrPair::Architectural)
    }

    /// Nothing else hides TSEG.
    fn requires_smrr(&self) -> bool {
        true
    }
}
