// SPDX-License-Identifier: MIT OR Apache-2.0
//! The BIOS interface table the PMFW reads once at boot: 0x208 bytes, its
//! version first. The version must be the one the PMFW in the image
//! expects; PMFW releases differ in it (15 and 18 are in use). Only the
//! fields this code sets are named.
use zerocopy::{
    FromZeros,
    little_endian::{I16, I32, U16, U32},
};

/// The fan policy the PMFW runs without an EC (`FanTable_Override` and
/// the ten fields after it), 11 bytes.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromZeros)]
pub struct FanTable {
    /// 1: the PMFW runs this policy.
    pub enable: u8,
    pub hysteresis: u8,
    /// Temperatures, °C: low, medium, high, critical.
    pub temperatures: [u8; 4],
    /// PWM duty, %: low, medium, high.
    pub pwm: [u8; 3],
    /// 0: 25 kHz, 1: 100 Hz.
    pub frequency: u8,
    /// 1: positive.
    pub polarity: u8,
}

/// The table, 16-byte aligned for the SMU's DMA.
#[repr(C, align(16))]
#[derive(FromZeros)]
pub struct PpTable {
    /// 0x000
    pub(super) version: U32,
    /// 0x004: mW, as the two limits after it.
    pub(super) sustained_power_limit: U32,
    /// 0x008
    pub(super) fast_ppt_limit: U32,
    /// 0x00c
    pub(super) slow_ppt_limit: U32,
    /// 0x010
    pub(super) slow_ppt_time_constant: U32,
    /// 0x014
    pub(super) system_temperature_tracking: u8,
    _rsvd_015: [u8; 2],
    /// 0x017
    pub(super) aa_mode_en: u8,
    _rsvd_018: [u8; 4],
    /// 0x01c: °C (`CfgThermCtlValue`).
    pub(super) thermal_limit: U32,
    /// 0x020: mA, as the five VRM current limits after it.
    pub(super) vrm_vdd_current_limit: U32,
    /// 0x024
    pub(super) vrm_vdd_maximum_current_limit: U32,
    /// 0x028
    pub(super) vrm_soc_current_limit: U32,
    /// 0x02c
    pub(super) vrm_soc_maximum_current_limit: U32,
    /// 0x030
    pub(super) vrm_sr_current_limit: U32,
    /// 0x034
    pub(super) vrm_sr_maximum_current_limit: U32,
    _rsvd_038: [u8; 0x0d],
    /// 0x045
    pub(super) sw_sci_gpe_id: u8,
    /// 0x046: `FCH_IOMUX_19` and `FCH_IOMUX_20`, the pad mux functions
    /// the PMFW restores on S0i3 exit (0: SMBUS1, 1: I2C3, 2: I3C3).
    pub(super) fch_iomux_19_20: [u8; 2],
    /// 0x048
    pub(super) stt_pcb_sensor_count: u8,
    _rsvd_049: u8,
    /// 0x04a
    pub(super) stt_min_power_limit: U16,
    /// 0x04c: signed (`int16_t` in `openSIL-68ea1160` `SmuPhx.h`).
    pub(super) stt_m1: I16,
    /// 0x04e
    pub(super) stt_m2: I16,
    /// 0x050
    pub(super) stt_m3: I16,
    /// 0x052
    pub(super) stt_m4: I16,
    /// 0x054
    pub(super) stt_m5: I16,
    /// 0x056
    pub(super) stt_m6: I16,
    /// 0x058
    pub(super) stt_c_apu: I16,
    /// 0x05a
    pub(super) stt_c_hs2: I16,
    /// 0x05c
    pub(super) stt_alpha_apu: U16,
    /// 0x05e
    pub(super) stt_alpha_hs2: U16,
    /// 0x060
    pub(super) stt_skin_temperature_limit_apu: U16,
    /// 0x062
    pub(super) stt_skin_temperature_limit_hs2: U16,
    /// 0x064
    pub(super) stt_error_coeff: U16,
    /// 0x066
    pub(super) stt_error_rate_coeff: U16,
    /// 0x068
    pub(super) fan: FanTable,
    _rsvd_073: [u8; 0x11],
    /// 0x084
    pub(super) core_dldo_psm_margin: I16,
    _rsvd_086: [u8; 0x14],
    /// 0x09a
    pub(super) core_count_control_en: u8,
    _rsvd_09b: [u8; 0xe],
    /// 0x0a9
    pub(super) stb_verbosity_level: u8,
    _rsvd_0aa: [u8; 0x16],
    /// 0x0c0: telemetry slopes and signed offsets for VDD, SoC and SR rails.
    pub(super) telemetry_vddcr_vdd_slope: U32,
    /// 0x0c4
    pub(super) telemetry_vddcr_vdd_offset: I32,
    /// 0x0c8
    pub(super) telemetry_vddcr_soc_slope: U32,
    /// 0x0cc
    pub(super) telemetry_vddcr_soc_offset: I32,
    /// 0x0d0
    pub(super) telemetry_vddcr_sr_slope: U32,
    /// 0x0d4
    pub(super) telemetry_vddcr_sr_offset: I32,
    _rsvd_0d8: [u8; 4],
    /// 0x0dc: `DfCstateConfigOverride` and the six DF C-state fields
    /// after it (`MmStutterOptEn`, `DceElptModeEn`, `PwrGateEn`,
    /// `FclkPwrDnEn`, `SelfRefrEn`, `UclkPwrDnEn`).
    pub(super) df_cstate: [u8; 7],
    _rsvd_0e3: u8,
    /// 0x0e4: `DfLightCstateConfigOverride` and the nine CCM monitor
    /// fields after it.
    pub(super) df_light_cstate: [u8; 10],
    _rsvd_0ee: [u8; 0x1b],
    /// 0x109
    pub(super) gfx_clk_source: u8,
    _rsvd_10a: u8,
    /// 0x10b
    pub(super) apcc_enable: u8,
    _rsvd_10c: [u8; 2],
    /// 0x10e: MHz.
    pub(super) gfxclk_init_freq: U16,
    _rsvd_110: [u8; 6],
    /// 0x116: MHz.
    pub(super) gfxclk_fmin_override: U16,
    _rsvd_118: [u8; 0x10],
    /// 0x128
    pub(super) vddcr_vdd_psi7_en: u8,
    /// 0x129
    pub(super) vddcr_soc_psi7_en: u8,
    _rsvd_12a: u8,
    /// 0x12b: `PsiDecayConditionVddRail`, `...SocRail`, `...SrRail`.
    pub(super) psi_decay_condition: [u8; 3],
    /// 0x12e
    pub(super) psi_decay_condition_override: u8,
    _rsvd_12f: u8,
    /// 0x130
    pub(super) vddm_cldo_fast_startup_en: u8,
    /// 0x131
    pub(super) vddm_cldo_ov_det_en: u8,
    _rsvd_132: [u8; 2],
    /// 0x134
    pub(super) fclk_dpm_optimization_en: u8,
    _rsvd_135: [u8; 0xd3],
}

const _: () = {
    use core::mem::offset_of;
    assert!(size_of::<FanTable>() == 11);
    assert!(offset_of!(PpTable, slow_ppt_time_constant) == 0x010);
    assert!(offset_of!(PpTable, thermal_limit) == 0x01c);
    assert!(offset_of!(PpTable, vrm_vdd_current_limit) == 0x020);
    assert!(offset_of!(PpTable, vrm_soc_current_limit) == 0x028);
    assert!(offset_of!(PpTable, vrm_sr_current_limit) == 0x030);
    assert!(offset_of!(PpTable, sw_sci_gpe_id) == 0x045);
    assert!(offset_of!(PpTable, stt_m3) == 0x050);
    assert!(offset_of!(PpTable, stt_c_hs2) == 0x05a);
    assert!(offset_of!(PpTable, stt_alpha_hs2) == 0x05e);
    assert!(offset_of!(PpTable, stt_skin_temperature_limit_hs2) == 0x062);
    assert!(offset_of!(PpTable, fan) == 0x068);
    assert!(offset_of!(PpTable, core_dldo_psm_margin) == 0x084);
    assert!(offset_of!(PpTable, telemetry_vddcr_vdd_slope) == 0x0c0);
    assert!(offset_of!(PpTable, telemetry_vddcr_sr_offset) == 0x0d4);
    assert!(offset_of!(PpTable, df_cstate) == 0x0dc);
    assert!(offset_of!(PpTable, gfx_clk_source) == 0x109);
    assert!(offset_of!(PpTable, psi_decay_condition) == 0x12b);
    assert!(offset_of!(PpTable, fclk_dpm_optimization_en) == 0x134);
    // The table's 0x208 bytes, up to the next 16-byte boundary.
    assert!(offset_of!(PpTable, _rsvd_135) + 0xd3 == 0x208);
    assert!(size_of::<PpTable>() == 0x210);
};

impl PpTable {
    /// The table of `version` before a part's and a board's settings: what
    /// the vendor firmware's template has, with
    /// `df_cstate = [1, 1, 0, 0, 1, 1, 1]` (which makes D18F5x300 0x3500).
    pub fn new(version: u32) -> Self {
        Self {
            version: version.into(),
            df_cstate: [1, 1, 0, 0, 1, 1, 1],
            df_light_cstate: [1, 8, 2, 4, 2, 7, 6, 2, 3, 0],
            apcc_enable: 1,
            vddcr_vdd_psi7_en: 1,
            vddcr_soc_psi7_en: 1,
            psi_decay_condition_override: 1,
            vddm_cldo_fast_startup_en: 1,
            vddm_cldo_ov_det_en: 1,
            fclk_dpm_optimization_en: 1,
            ..Self::new_zeroed()
        }
    }
}
