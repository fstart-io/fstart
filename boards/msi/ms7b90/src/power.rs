// SPDX-License-Identifier: MIT OR Apache-2.0
//! The SMU's power configuration as the board's own firmware (E7B90AMT.1HD)
//! has it at its Setup defaults: the CPU's fused limits apply. 7B90v1G raises
//! them to 1000 W, 114 A TDC and 168 A EDC.
use fstart_driver_amd::{
    cpu::Revision,
    smu::v11::{
        desktop::{CcxDonePolicy, Interface},
        desktop_pptable::{Common, FanCurve, FanSku, Telemetry},
    },
};
use fstart_platform_amd::am4::Power;

/// A fan curve in the vendor's byte order: override, hysteresis, the four
/// temperatures in degrees C, the three duties in percent, frequency and
/// polarity.
const fn fan(limits: u32, bytes: [u8; 11]) -> FanSku {
    let [
        override_enabled,
        hysteresis,
        low_temp,
        medium_temp,
        high_temp,
        critical_temp,
        low_pwm,
        medium_pwm,
        high_pwm,
        pwm_frequency,
        polarity,
    ] = bytes;
    FanSku {
        power_and_thermal_limit: limits,
        curve: FanCurve {
            override_enabled,
            hysteresis,
            low_temp,
            medium_temp,
            high_temp,
            critical_temp,
            low_pwm,
            medium_pwm,
            high_pwm,
            pwm_frequency,
            polarity,
        },
    }
}

/// The curves by the package's `watts << 16 | degrees C`.
static MATISSE_FANS: [FanSku; 3] = [
    fan(0x0041_005f, [1, 5, 0, 0x32, 0x50, 0x64, 0, 0, 0x3c, 0, 1]),
    fan(0x005f_005f, [1, 5, 0, 0x32, 0x50, 0x64, 0, 0, 0x3c, 0, 1]),
    fan(
        0x0069_005f,
        [1, 5, 0x32, 0x33, 0x3c, 0x64, 0, 0x23, 0x64, 0, 1],
    ),
];
static VERMEER_FANS: [FanSku; 4] = [
    fan(0x0041_005f, [1, 5, 0, 0x32, 0x51, 0x64, 0, 0, 0x32, 0, 1]),
    fan(0x005f_005f, [1, 5, 0, 0x32, 0x50, 0x64, 0, 0, 0x3c, 0, 1]),
    fan(
        0x0069_005f,
        [1, 5, 0x32, 0x33, 0x4b, 0x64, 0, 0x23, 0x46, 0, 1],
    ),
    fan(
        0x0069_005a,
        [1, 5, 0x32, 0x33, 0x4b, 0x64, 0, 0x23, 0x46, 0, 1],
    ),
];

/// What both CPUs' tables have: the full scale of the board's current
/// telemetry.
fn common() -> Common {
    Common {
        telemetry: Telemetry {
            cpu_full_scale_current: 220.into(),
            soc_full_scale_current: 96.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn matisse() -> Power {
    Power {
        table: Common {
            temp_curve_filter_enable: 1,
            ..common()
        },
        fans: &MATISSE_FANS,
        ccx_done: |_| CcxDonePolicy {
            feature_mask: Interface::Mts.feature_mask(),
            dc_btc: Some([0x80, 0]),
            fll_btc: false,
            vdd_off_vid: None,
        },
        package_override: None,
    }
}

/// PCD 0x549.
const PACKAGE_OVERRIDE: u8 = 3;

pub fn vermeer() -> Power {
    Power {
        table: common(),
        fans: &VERMEER_FANS,
        ccx_done: |revision| CcxDonePolicy {
            feature_mask: Interface::Vmr.feature_mask(),
            // SmuV11DxeVMR 0x1c50 replaces PCD 0x599 from B0 on.
            dc_btc: Some([
                if revision == Revision::VmrA0 {
                    0x86
                } else {
                    0x77
                },
                0,
            ]),
            fll_btc: true,
            vdd_off_vid: None,
        },
        package_override: Some(PACKAGE_OVERRIDE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fstart_driver_amd::smu::v11::desktop_pptable::{MtsPpTable, VmrPpTable};
    use zerocopy::IntoBytes;

    /// The tables the vendor firmware hands the SMU on a Matisse (65 W), a
    /// one-CCD Vermeer (65 W) and a 5950X, captured in femu with four
    /// threads.
    #[test]
    fn the_vendors_tables() {
        let ids = [0, 1, 2, 3];
        let table = |power: Power, limits| {
            let mut common = power.table;
            common.select_fan(limits, power.fans);
            common
        };
        assert_eq!(
            MtsPpTable::new(table(matisse(), 0x0041_005f), &ids).as_bytes(),
            include_bytes!("power/matisse.pptable")
        );
        for (limits, vendor) in [
            (0x0041_005f, include_bytes!("power/vermeer.pptable")),
            (0x0069_005a, include_bytes!("power/5950x.pptable")),
        ] {
            assert_eq!(
                VmrPpTable::new(table(vermeer(), limits), &ids).as_bytes(),
                vendor,
                "{limits:#x}"
            );
        }
    }
}
