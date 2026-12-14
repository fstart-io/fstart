// SPDX-License-Identifier: MIT OR Apache-2.0
//! SMU v13 (AmdNbioSmuV13: Genoa, Siena): its mailbox registers and the
//! message IDs its firmware takes. The S8040's V2.00 AmdNbioPei
//! (`ffcfefc8`) and Genoa's public `SMU/Common/SmuCommon.h` agree on the
//! registers. The common transport is [`super::Smu`] with [`MAILBOX`].

use super::{Error, Mailbox, SmuMessages, send1};
use crate::smn::SmnReg;

pub const MAILBOX: Mailbox = Mailbox {
    message: SmnReg::new(0x03b1_0530),
    response: SmnReg::new(0x03b1_057c),
    arguments: SmnReg::new(0x03b1_09c4),
    wait_before: false,
    argument_count: crate::smu::ARGUMENT_COUNT,
};

/// GetSmuVersion: the firmware revision in argument 0.
pub const GET_VERSION: u32 = 0x02;
/// `BIOSSMC_MSG_EnableSmuFeatures`: args `[standard, extended, high, 0, 0, 0]`.
pub const ENABLE_SMU_FEATURES: u32 = 0x03;
/// `BIOSSMC_MSG_FllBootTimeCalibration`: run core FLL boot-time calibration.
pub const FLL_BTC: u32 = 0x37;
/// `SMC_MSG_EnableHSMPInterrupts`: enable Host System Management Port interrupts.
pub const ENABLE_HSMP_INTERRUPTS: u32 = 0x41;
/// `SMC_MSG_SetSyncFloodToApml`: forward sync-flood events to APML (`0`/`1`).
pub const SET_SYNC_FLOOD_TO_APML: u32 = 0x42;

/// SMU clock-gating bit in the primary feature word (bit 20).
pub const FEATURE_CLOCK_GATING: u32 = 1 << 20;

/// Default SP5/SP6 RS SMU feature mask (`SmuFixupPlatformConfigSP5` in Genoa
/// V241 `AmdNbioDxe` `0x9fe0` and Siena V200 `AmdNbioDxe` `0x9adc`), including
/// DF C-states (bit 19), clock gating (bit 20), and `FEATURE_CPPC` (bit 22).
pub const DEFAULT_FEATURES: u32 = 0x0c5b_47ff;

/// Default SP5/SP6 RS extended SMU feature mask (`SmuFeatureControlExt`).
pub const DEFAULT_FEATURES_EXT: u32 = 0x0000_00c2;

/// Enable SMU firmware features on an RS socket. Call on the BSP before
/// reading CPPC capability MSRs (`0xC001_02B0`) for ACPI `_CPC`.
pub fn enable_features(
    smu: &impl SmuMessages,
    standard: u32,
    extended: u32,
    high: u32,
) -> Result<(), Error> {
    let mut args = [standard, extended, high, 0, 0, 0];
    smu.send(ENABLE_SMU_FEATURES, &mut args)
}

/// Run core FLL boot-time calibration (`FllBtcEnable`).
pub fn fll_btc(smu: &impl SmuMessages) -> Result<(), Error> {
    send1(smu, FLL_BTC, 0).map(drop)
}

/// Configure whether the SMU forwards sync-flood events to APML.
pub fn set_sync_flood_to_apml(smu: &impl SmuMessages, enable: bool) -> Result<(), Error> {
    send1(smu, SET_SYNC_FLOOD_TO_APML, u32::from(enable)).map(drop)
}

/// Enable Host System Management Port (HSMP) interrupts on the SMU.
pub fn enable_hsmp_interrupts(smu: &impl SmuMessages) -> Result<(), Error> {
    send1(smu, ENABLE_HSMP_INTERRUPTS, 0).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smu::{Error, SmuMessages, model::SmuModel, response};

    #[test]
    fn message_bound_and_common_transport() {
        let m = SmuModel::new(MAILBOX, response::OK);
        let smu = m.smu(0x51);
        smu.send(0x50, &mut [0; 6]).unwrap();
        assert_eq!(
            smu.send(0x51, &mut [0; 6]),
            Err(Error::Rejected(response::UNKNOWN_CMD))
        );
        assert_eq!(m.ids(), [0x50]);
    }

    #[test]
    fn late_init_messages_fit_genoa_and_siena_limits() {
        for limit in [0x48, 0x51] {
            let m = SmuModel::new(MAILBOX, response::OK);
            let smu = m.smu(limit);
            enable_features(&smu, DEFAULT_FEATURES, DEFAULT_FEATURES_EXT, 0).unwrap();
            fll_btc(&smu).unwrap();
            set_sync_flood_to_apml(&smu, true).unwrap();
            enable_hsmp_interrupts(&smu).unwrap();
            assert_eq!(
                m.ids(),
                [
                    ENABLE_SMU_FEATURES,
                    FLL_BTC,
                    SET_SYNC_FLOOD_TO_APML,
                    ENABLE_HSMP_INTERRUPTS,
                ]
            );
            let sent = m.sent.borrow();
            assert_eq!(
                sent[0].1,
                [DEFAULT_FEATURES, DEFAULT_FEATURES_EXT, 0, 0, 0, 0]
            );
            assert_eq!(sent[1].1, [0; 6]);
            assert_eq!(sent[2].1, [1, 0, 0, 0, 0, 0]);
            assert_eq!(sent[3].1, [0; 6]);
        }
    }
}
