// SPDX-License-Identifier: MIT OR Apache-2.0
//! Board inputs to PMFW. The boot table and the post-CCX messages use the
//! same limits. The table offsets and mailbox layout are not board data.
use super::{Error, SmuMessages, pptable::*};

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub sustained_mw: u32,
    pub fast_mw: u32,
    pub slow_mw: u32,
}

/// Skin temperature tracking coefficients in PMFW's fixed-point units.
#[derive(Debug, Clone, Copy)]
pub struct Tracking {
    pub pcb_sensors: u8,
    pub min_power_mw: u16,
    pub m1: u16,
    pub m2: u16,
    pub c_apu: u16,
    pub alpha_apu: u16,
    pub skin_limit_apu: u16,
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
    pub tracking: Option<Tracking>,
    pub aa_mode: bool,
    pub sci_gpe: u8,
    pub gpio: Gpios,
    pub vdd_off_vid: Option<u32>,
}

impl Config {
    pub const fn new(fallback_version: u32) -> Self {
        Self {
            fallback_version,
            limits: None,
            tracking: None,
            aa_mode: false,
            sci_gpe: 0x1b,
            gpio: Gpios::new(&[]),
            vdd_off_vid: None,
        }
    }

    pub(super) fn apply(&self, table: &mut PpTable) {
        table.set(SW_SCI_GPE_ID, self.sci_gpe);
        table.set(AA_MODE_EN, u8::from(self.aa_mode));
        if let Some(limits) = self.limits {
            table.set(SUSTAINED_POWER_LIMIT, limits.sustained_mw);
            table.set(FAST_PPT_LIMIT, limits.fast_mw);
            table.set(SLOW_PPT_LIMIT, limits.slow_mw);
        }
        if let Some(stt) = self.tracking {
            table.set(SYSTEM_TEMPERATURE_TRACKING, 1);
            table.set(STT_PCB_SENSOR_COUNT, stt.pcb_sensors);
            table.set(STT_MIN_POWER_LIMIT, stt.min_power_mw);
            table.set(STT_M1, stt.m1);
            table.set(STT_M2, stt.m2);
            table.set(STT_C_APU, stt.c_apu);
            table.set(STT_ALPHA_APU, stt.alpha_apu);
            table.set(STT_SKIN_TEMPERATURE_LIMIT_APU, stt.skin_limit_apu);
            table.set(STT_ERROR_COEFF, stt.error_coeff);
            table.set(STT_ERROR_RATE_COEFF, stt.error_rate_coeff);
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
