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
    /// `MSR_PKG_CST_CONFIG_CONTROL` (0xe2), for each core.
    PackageCState [
        /// The deepest package C-state; 7 is no limit.
        LIMIT OFFSET(0) NUMBITS(3) [
            Unlimited = 7
        ],
        LOCK OFFSET(15) NUMBITS(1) []
    ]
];
const PACKAGE_C_STATE: Msr<PackageCState::Register> = Msr::new(0xe2);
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
                c_state.modify(PackageCState::LIMIT::Unlimited + PackageCState::LOCK::SET);
            }
            skylake::lock_aes(&cpu);
        }
        // SAFETY: an Intel processor; no model-specific bits.
        unsafe { feature_control::enable_and_lock(0) };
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
