//! Intel Atom Pineview (family 6, model 1Ch/26h) CPU driver.

use crate::x86::cpu::intel::smm::{SmmCpu, SmrrPair, X86SaveStateFormat};
use crate::x86::cpu::intel::{common_power, feature_control};
use crate::x86::mp::{CpuDriver, CpuIdMatch, CpuVendor};

static PINEVIEW_IDS: &[CpuIdMatch] = &[
    CpuIdMatch {
        vendor: CpuVendor::Intel,
        signature: 0x106c0,
        mask: CpuIdMatch::EXACT_MASK,
    },
    // Atom 230 stepping 2 (D945GCLF Socket 441 reports 0x106c2).
    CpuIdMatch {
        vendor: CpuVendor::Intel,
        signature: 0x106c2,
        mask: CpuIdMatch::EXACT_MASK,
    },
    CpuIdMatch {
        vendor: CpuVendor::Intel,
        signature: 0x106ca,
        mask: CpuIdMatch::EXACT_MASK,
    },
];

pub struct PineviewCpuDriver {
    pmbase: u32,
    microcode: Option<&'static [u8]>,
}

impl PineviewCpuDriver {
    pub fn new(pmbase: u32, microcode: Option<&'static [u8]>) -> Self {
        Self { pmbase, microcode }
    }
}

impl SmmCpu for PineviewCpuDriver {
    fn smm_save_state_format(&self) -> X86SaveStateFormat {
        X86SaveStateFormat::IntelEm64t
    }

    /// Model 1Ch Atoms have no usable SMRR, even though MTRRCAP advertises
    /// one: the SDM lists its SMRR MSRs as unavailable and EDK2 refuses to
    /// enable SMRR on 06_1CH. Coreboot's `model_106cx` programs the Core 2
    /// pair anyway; on the D41S that left SMM unable to complete locked
    /// accesses to TSEG whenever their lines were not already cached.
    fn smrr_pair(&self) -> Option<SmrrPair> {
        None
    }
}

impl CpuDriver for PineviewCpuDriver {
    fn name(&self) -> &'static str {
        "Intel Atom Pineview (106cx)"
    }

    fn id_table(&self) -> &'static [CpuIdMatch] {
        PINEVIEW_IDS
    }

    fn update_microcode(&self) {
        if let Some(blob) = self.microcode {
            let cpu = crate::x86::mp::current_cpu_index();
            let before = crate::x86::cpu::intel::microcode::current_revision();
            fstart_log::info!("microcode: cpu{} before rev={:#x}", cpu, before);
            // SAFETY: board code supplies a firmware-image-backed Intel
            // microcode blob that remains reachable throughout MP init.
            unsafe { crate::x86::cpu::intel::microcode::update_current_cpu_logged(blob) };
            let after = crate::x86::cpu::intel::microcode::current_revision();
            fstart_log::info!("microcode: cpu{} after rev={:#x}", cpu, after);
        }
    }

    fn init_cpu(&self) {
        // SAFETY: Pineview implements these MSRs; no Core 2-only bits are set.
        unsafe {
            common_power::configure_c_states(self.pmbase, 0);
            common_power::configure_misc(0);
        }
        // SAFETY: model 1Ch Atoms implement IA32_FEATURE_CONTROL.
        unsafe { feature_control::enable_and_lock(0) };
        fstart_log::info!("cpu: Pineview MSR configuration complete");
    }

    fn post_mp_init(&self) {
        fstart_log::info!("cpu: Pineview post-MP init complete");
    }
}
