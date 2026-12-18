// SPDX-License-Identifier: MIT OR Apache-2.0
//! The BIOS interface table the PMFW reads once at boot (openSIL
//! `SMU_PP_TABLE`, `xUSL/SMU/Phx/SmuPhx.h`): 0x208 bytes, its version first.
//! The version must be the one the PMFW in the image expects: 18 on the
//! Framework 16 4.05 image, 15 on the GMKtec K11's. Only the fields this
//! code sets are named; the offsets are the C layout's (checked against
//! the K11 donor's table reader, `analysis/nbio/pass2/table-fields.md` of
//! the gmktec-k11 workspace).
use core::marker::PhantomData;

/// The table's size.
pub const SIZE: usize = 0x208;

/// A field of the table: its offset and width.
pub struct Field<T> {
    offset: usize,
    width: PhantomData<T>,
}
const fn at<T>(offset: usize) -> Field<T> {
    Field {
        offset,
        width: PhantomData,
    }
}

pub const VERSION: Field<u32> = at(0x000);
pub const SUSTAINED_POWER_LIMIT: Field<u32> = at(0x004);
pub const FAST_PPT_LIMIT: Field<u32> = at(0x008);
pub const SLOW_PPT_LIMIT: Field<u32> = at(0x00c);
pub const SYSTEM_TEMPERATURE_TRACKING: Field<u8> = at(0x014);
pub const AA_MODE_EN: Field<u8> = at(0x017);
pub const SW_SCI_GPE_ID: Field<u8> = at(0x045);
/// `FCH_IOMUX_19` and `FCH_IOMUX_20`: pad mux functions PMFW restores on
/// S0i3 exit (`0`: SMBUS1, `1`: I2C3, `2`: I3C3).
pub const FCH_IOMUX_19_20: Field<[u8; 2]> = at(0x046);
pub const STT_PCB_SENSOR_COUNT: Field<u8> = at(0x048);
pub const STT_MIN_POWER_LIMIT: Field<u16> = at(0x04a);
pub const STT_M1: Field<u16> = at(0x04c);
pub const STT_M2: Field<u16> = at(0x04e);
pub const STT_C_APU: Field<u16> = at(0x058);
pub const STT_ALPHA_APU: Field<u16> = at(0x05c);
pub const STT_SKIN_TEMPERATURE_LIMIT_APU: Field<u16> = at(0x060);
pub const STT_ERROR_COEFF: Field<u16> = at(0x064);
pub const STT_ERROR_RATE_COEFF: Field<u16> = at(0x066);
/// `FanTable_Override` and the ten fields after it, in [`FanPolicy`] order.
pub const FAN_TABLE: Field<[u8; 11]> = at(0x068);
pub const CORE_DLDO_PSM_MARGIN: Field<u16> = at(0x084);
pub const CORE_COUNT_CONTROL_EN: Field<u8> = at(0x09a);
pub const STB_VERBOSITY_LEVEL: Field<u8> = at(0x0a9);
/// `DfCstateConfigOverride` and the six DF C-state fields after it
/// (`MmStutterOptEn`, `DceElptModeEn`, `PwrGateEn`, `FclkPwrDnEn`,
/// `SelfRefrEn`, `UclkPwrDnEn`).
pub const DF_CSTATE: Field<[u8; 7]> = at(0x0dc);
/// `DfLightCstateConfigOverride` and the nine CCM monitor fields after it.
pub const DF_LIGHT_CSTATE: Field<[u8; 10]> = at(0x0e4);
pub const GFX_CLK_SOURCE: Field<u8> = at(0x109);
pub const APCC_ENABLE: Field<u8> = at(0x10b);
pub const GFXCLK_INIT_FREQ: Field<u16> = at(0x10e);
pub const GFXCLK_FMIN_OVERRIDE: Field<u16> = at(0x116);
pub const VDDCR_VDD_PSI7_EN: Field<u8> = at(0x128);
pub const VDDCR_SOC_PSI7_EN: Field<u8> = at(0x129);
/// `PsiDecayConditionVddRail`, `...SocRail`, `...SrRail`.
pub const PSI_DECAY_CONDITION: Field<[u8; 3]> = at(0x12b);
pub const PSI_DECAY_CONDITION_OVERRIDE: Field<u8> = at(0x12e);
pub const VDDM_CLDO_FAST_STARTUP_EN: Field<u8> = at(0x130);
pub const VDDM_CLDO_OV_DET_EN: Field<u8> = at(0x131);
pub const FCLK_DPM_OPTIMIZATION_EN: Field<u8> = at(0x134);

/// What a field holds.
pub trait Value: Copy {
    const WIDTH: usize;
    fn store(self, bytes: &mut [u8]);
}
macro_rules! int {
    ($($t:ty)*) => {$(
        impl Value for $t {
            const WIDTH: usize = size_of::<$t>();
            fn store(self, bytes: &mut [u8]) {
                bytes.copy_from_slice(&self.to_le_bytes());
            }
        }
    )*};
}
int!(u8 u16 u32);
impl<const N: usize> Value for [u8; N] {
    const WIDTH: usize = N;
    fn store(self, bytes: &mut [u8]) {
        bytes.copy_from_slice(&self);
    }
}

/// The fan policy the PMFW runs without an EC (openSIL `FAN_POLICY`'s
/// table fields).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FanPolicy {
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
#[derive(Clone)]
pub struct PpTable(pub [u8; SIZE]);
impl PpTable {
    /// openSIL's `PPTableDefault` with `version` (matched against the
    /// Framework 16 4.05 and K11 `AmdNbioPei` templates, which set
    /// `DF_CSTATE = [1, 1, 0, 0, 1, 1, 1]` -> `D18F5x300 = 0x3500`).
    pub fn opensil_default(version: u32) -> Self {
        let mut table = Self([0; SIZE]);
        table.set(VERSION, version);
        table.set(DF_CSTATE, [1, 1, 0, 0, 1, 1, 1]);
        table.set(DF_LIGHT_CSTATE, [1, 8, 2, 4, 2, 7, 6, 2, 3, 0]);
        table.set(APCC_ENABLE, 1);
        table.set(VDDCR_VDD_PSI7_EN, 1);
        table.set(VDDCR_SOC_PSI7_EN, 1);
        table.set(PSI_DECAY_CONDITION_OVERRIDE, 1);
        table.set(VDDM_CLDO_FAST_STARTUP_EN, 1);
        table.set(VDDM_CLDO_OV_DET_EN, 1);
        table.set(FCLK_DPM_OPTIMIZATION_EN, 1);
        table
    }
    pub fn set<T: Value>(&mut self, field: Field<T>, value: T) {
        value.store(&mut self.0[field.offset..field.offset + T::WIDTH]);
    }
    /// Use `fan` (`FanTable_Override` = 1).
    pub fn set_fan(&mut self, fan: &FanPolicy) {
        let [low, medium, high, critical] = fan.temperatures;
        let [pwm_low, pwm_medium, pwm_high] = fan.pwm;
        self.set(
            FAN_TABLE,
            [
                1,
                fan.hysteresis,
                low,
                medium,
                high,
                critical,
                pwm_low,
                pwm_medium,
                pwm_high,
                fan.frequency,
                fan.polarity,
            ],
        );
    }
}
