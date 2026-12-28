// SPDX-License-Identifier: MIT OR Apache-2.0
//! Alder Lake / Raptor Lake client CPU driver (hybrid P-core and E-core).
//!
//! Reuses shared Intel MSR/SMM helpers from [`skylake`].

use super::{
    common_power::MISC_ENABLE, feature_control, microcode, skylake, smm::SmmCpu, smrr::SmrrPair,
    topology,
};
use crate::x86::cpu::msr::{Msr, MsrAccess, NativeMsr};
use crate::x86::mp::{CpuDriver, CpuIdMatch, CpuVendor};
use fstart_smm::X86SaveStateFormat;
use tock_registers::interfaces::ReadWriteable;

const MISC: Msr<MISC_ENABLE::Register> = Msr::new(0x1a0);

/// ADL-S/HX (`0x9067x`), ADL-P (`0x906ax`), RPL-S B0 / BTL-B0 (`0xb067x`),
/// RPL-P (`0xb06ax`), ADL-N (`0xb06ex`), RPL-S C0/H0 / BTL-C0/H0 (`0xb06fx`),
/// BTL-A0 (`0xd067x`).
const CPU_IDS: &[CpuIdMatch] = &[
    CpuIdMatch {
        vendor: CpuVendor::Intel,
        signature: 0x0009_0670,
        mask: 0x0fff_0ff0,
    },
    CpuIdMatch {
        vendor: CpuVendor::Intel,
        signature: 0x0009_06a0,
        mask: 0x0fff_0ff0,
    },
    CpuIdMatch {
        vendor: CpuVendor::Intel,
        signature: 0x000b_0670,
        mask: 0x0fff_0ff0,
    },
    CpuIdMatch {
        vendor: CpuVendor::Intel,
        signature: 0x000b_06a0,
        mask: 0x0fff_0ff0,
    },
    CpuIdMatch {
        vendor: CpuVendor::Intel,
        signature: 0x000b_06e0,
        mask: 0x0fff_0ff0,
    },
    CpuIdMatch {
        vendor: CpuVendor::Intel,
        signature: 0x000b_06f0,
        mask: 0x0fff_0ff0,
    },
    CpuIdMatch {
        vendor: CpuVendor::Intel,
        signature: 0x000d_0670,
        mask: 0x0fff_0ff0,
    },
];

pub struct AlderLakeCpuDriver {
    /// Microcode blob in flash, kept mapped throughout MP init.
    microcode: Option<&'static [u8]>,
}

impl AlderLakeCpuDriver {
    #[must_use]
    pub const fn new(microcode: Option<&'static [u8]>) -> Self {
        Self { microcode }
    }
}

impl CpuDriver for AlderLakeCpuDriver {
    fn name(&self) -> &'static str {
        "Intel Alder Lake/Raptor Lake"
    }

    fn logical_cpu_count(&self) -> Option<u16> {
        // SAFETY: MSR_CORE_THREAD_COUNT (0x35) exists on Alder Lake / Raptor
        // Lake / Bartlett Lake and reports total enabled logical threads.
        unsafe { topology::msr_logical_cpu_count() }
    }

    fn id_table(&self) -> &'static [CpuIdMatch] {
        CPU_IDS
    }

    fn update_microcode(&self) {
        if let Some(blob) = self.microcode {
            // SAFETY: microcode blob stays mapped in flash throughout MP init.
            unsafe { microcode::update_current_cpu_logged(blob) };
        }
    }

    fn init_cpu(&self) {
        // Deliberately omit `enable_machine_checks` before `FspSiliconInit`:
        // on RPL-S (`MCG_CAP=0xc16`), writing `IA32_MCi_CTL = u64::MAX` before
        // `FspSiliconInit` causes a silent reset (banks 7 and 9..16 report
        // latched `MCi_STATUS` with `EN=0` after `FspSiliconInit`). Also omit
        // `lock_aes`: not enabled on Alder Lake / Raptor Lake.
        //
        // SAFETY: `id_table` matched an Alder Lake / Raptor Lake / Bartlett
        // Lake processor.
        let cpu = unsafe { NativeMsr::new() };
        cpu.reg(MISC).modify(
            MISC_ENABLE::FAST_STRINGS::SET
                + MISC_ENABLE::TM1::SET
                + MISC_ENABLE::EIST::SET
                + MISC_ENABLE::TURBO_DISABLE::CLEAR,
        );
        cpu.reg(skylake::PIC_MESSAGE_CONTROL)
            .modify(skylake::PicMessageControl::TPR_UPDATES_DISABLE::CLEAR);
        // SAFETY: Intel processor; enables VMX/LMCE only when supported.
        unsafe { feature_control::enable_and_lock(feature_control::local_machine_check(&cpu)) };
    }
}

impl SmmCpu for AlderLakeCpuDriver {
    fn smm_save_state_format(&self) -> X86SaveStateFormat {
        X86SaveStateFormat::IntelEm64t
    }

    fn smrr_pair(&self) -> Option<SmrrPair> {
        Some(SmrrPair::Architectural)
    }

    fn requires_smrr(&self) -> bool {
        true
    }
}
