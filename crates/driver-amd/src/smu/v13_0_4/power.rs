// SPDX-License-Identifier: MIT OR Apache-2.0
//! Board inputs to PMFW. The boot table and the post-CCX messages use the
//! same limits. The table offsets and mailbox layout are not board data.
use super::{Error, SmuMessages, pptable::PpTable};
use core::num::NonZeroU32;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub sustained_mw: u32,
    pub fast_mw: u32,
    pub slow_mw: u32,
}

/// VRM current limits (mA) for a single rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RailLimit {
    pub sustained_ma: u32,
    pub maximum_ma: u32,
}

/// Optional per-rail VRM current limits across VDD, SoC and SR rails.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Vrm {
    pub vdd: Option<RailLimit>,
    pub soc: Option<RailLimit>,
    pub sr: Option<RailLimit>,
}

/// Telemetry slope and signed offset for a single rail (`SmuPhx.h`
/// `TelemetryVddcr{Vdd,Soc,Sr}{Slope,Offset}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RailTelemetry {
    pub slope: u32,
    pub offset: i32,
}

/// Optional per-rail telemetry calibration across VDD, SoC and SR rails.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Telemetry {
    pub vdd: Option<RailTelemetry>,
    pub soc: Option<RailTelemetry>,
    pub sr: Option<RailTelemetry>,
}

/// Skin temperature tracking coefficients in PMFW's fixed-point units.
#[derive(Debug, Clone, Copy)]
pub struct Tracking {
    pub pcb_sensors: u8,
    pub min_power_mw: u16,
    pub m1: i16,
    pub m2: i16,
    pub m3: i16,
    pub m4: i16,
    pub m5: i16,
    pub m6: i16,
    pub c_apu: i16,
    pub c_hs2: i16,
    pub alpha_apu: u16,
    pub alpha_hs2: u16,
    pub skin_limit_apu: u16,
    pub skin_limit_hs2: u16,
    pub error_coeff: u16,
    pub error_rate_coeff: u16,
}

/// PMFW Table 3: up to 32 SMN address/value pairs, zero padded.
#[derive(Debug, Clone, Copy)]
pub struct Gpios(&'static [(u8, u32)]);

impl Gpios {
    pub const fn new(entries: &'static [(u8, u32)]) -> Self {
        assert!(entries.len() <= 32);
        Self(entries)
    }

    pub fn table(self) -> Option<[[u32; 2]; 32]> {
        if self.0.is_empty() {
            return None;
        }
        let mut table = [[0; 2]; 32];
        for (pair, &(pin, value)) in table.iter_mut().zip(self.0) {
            *pair = [crate::fch::gpio::Pin(pin.into()).smn(), value];
        }
        Some(table)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Config {
    /// Used only when the image's PMFW cannot report its BIOS interface.
    pub fallback_version: u32,
    pub limits: Option<Limits>,
    /// Optional slow PPT time constant; `None` leaves the PMFW default.
    pub slow_time_constant_s: Option<NonZeroU32>,
    /// Optional thermal control limit in °C; `None` leaves the PMFW default.
    pub thermal_limit_c: Option<NonZeroU32>,
    pub vrm: Option<Vrm>,
    pub telemetry: Option<Telemetry>,
    pub tracking: Option<Tracking>,
    pub aa_mode: bool,
    /// The GPE of the PMFW's software SCI.
    pub sci_gpe: u8,
    pub gpio: Gpios,
}

impl Config {
    pub(super) fn apply(&self, table: &mut PpTable) {
        table.sw_sci_gpe_id = self.sci_gpe;
        table.aa_mode_en = u8::from(self.aa_mode);
        if let Some(limits) = self.limits {
            table.sustained_power_limit = limits.sustained_mw.into();
            table.fast_ppt_limit = limits.fast_mw.into();
            table.slow_ppt_limit = limits.slow_mw.into();
        }
        if let Some(tc) = self.slow_time_constant_s {
            table.slow_ppt_time_constant = tc.get().into();
        }
        if let Some(limit) = self.thermal_limit_c {
            table.thermal_limit = limit.get().into();
        }
        if let Some(vrm) = self.vrm {
            if let Some(rail) = vrm.vdd {
                table.vrm_vdd_current_limit = rail.sustained_ma.into();
                table.vrm_vdd_maximum_current_limit = rail.maximum_ma.into();
            }
            if let Some(rail) = vrm.soc {
                table.vrm_soc_current_limit = rail.sustained_ma.into();
                table.vrm_soc_maximum_current_limit = rail.maximum_ma.into();
            }
            if let Some(rail) = vrm.sr {
                table.vrm_sr_current_limit = rail.sustained_ma.into();
                table.vrm_sr_maximum_current_limit = rail.maximum_ma.into();
            }
        }
        if let Some(tel) = self.telemetry {
            if let Some(rail) = tel.vdd {
                table.telemetry_vddcr_vdd_slope = rail.slope.into();
                table.telemetry_vddcr_vdd_offset = rail.offset.into();
            }
            if let Some(rail) = tel.soc {
                table.telemetry_vddcr_soc_slope = rail.slope.into();
                table.telemetry_vddcr_soc_offset = rail.offset.into();
            }
            if let Some(rail) = tel.sr {
                table.telemetry_vddcr_sr_slope = rail.slope.into();
                table.telemetry_vddcr_sr_offset = rail.offset.into();
            }
        }
        if let Some(stt) = self.tracking {
            table.system_temperature_tracking = 1;
            table.stt_pcb_sensor_count = stt.pcb_sensors;
            table.stt_min_power_limit = stt.min_power_mw.into();
            table.stt_m1 = stt.m1.into();
            table.stt_m2 = stt.m2.into();
            table.stt_m3 = stt.m3.into();
            table.stt_m4 = stt.m4.into();
            table.stt_m5 = stt.m5.into();
            table.stt_m6 = stt.m6.into();
            table.stt_c_apu = stt.c_apu.into();
            table.stt_c_hs2 = stt.c_hs2.into();
            table.stt_alpha_apu = stt.alpha_apu.into();
            table.stt_alpha_hs2 = stt.alpha_hs2.into();
            table.stt_skin_temperature_limit_apu = stt.skin_limit_apu.into();
            table.stt_skin_temperature_limit_hs2 = stt.skin_limit_hs2.into();
            table.stt_error_coeff = stt.error_coeff.into();
            table.stt_error_rate_coeff = stt.error_rate_coeff.into();
        }
    }
}

impl Limits {
    /// Reassert the boot limits after PMFW enables power management.
    pub fn program(self, smu: &impl SmuMessages) -> Result<(), Error> {
        use crate::smu::send1;
        send1(smu, super::SET_STAPM_LIMIT, self.sustained_mw)?;
        send1(smu, super::SET_PPT_FAST_LIMIT, self.fast_mw)?;
        send1(smu, super::SET_PPT_SLOW_LIMIT, self.slow_mw)?;
        Ok(())
    }
}
