// SPDX-License-Identifier: MIT OR Apache-2.0
//! Brh's six-argument SMU mailbox (S4056 V241 FchKunlunPei 75d1f350h) and
//! feature enablement (openSIL `SmuInitBrh.c` / `SmuClassDflts.c`, V241
//! `AmdNbioDxe` `0x8b5c`).
use super::{Error, Mailbox, SmuMessages, send1};
use crate::smn::SmnReg;

pub const MAILBOX: Mailbox = Mailbox {
    message: SmnReg::new(0x03b1_0930),
    response: SmnReg::new(0x03b1_097c),
    arguments: SmnReg::new(0x03b1_09c4),
    argument_count: super::ARGUMENT_COUNT,
    wait_before: false,
};
pub const ID_LIMIT: u32 = 0x56;

/// `BIOSSMC_MSG_EnableSmuFeatures`: args `[standard, extended, high, 0, 0, 0]`.
pub const ENABLE_SMU_FEATURES: u32 = 0x03;
/// `BIOSSMC_MSG_FllBootTimeCalibration` (openSIL `SmuInitBrh.c` `0x37`).
pub const FLL_BTC: u32 = 0x37;
/// `SMC_MSG_EnableHSMPInterrupts` (openSIL `SmuInitBrh.c` `0x41`).
pub const ENABLE_HSMP_INTERRUPTS: u32 = 0x41;
/// `SMC_MSG_SetSyncFloodToApml` (openSIL `SmuInitBrh.c` `0x42`).
pub const SET_SYNC_FLOOD_TO_APML: u32 = 0x42;

/// LCLK deep-sleep bit in the primary feature word (bit 14).
pub const FEATURE_LCLK_DEEP_SLEEP: u32 = 1 << 14;
/// SMU clock-gating bit in the primary feature word (bit 20).
pub const FEATURE_CLOCK_GATING: u32 = 1 << 20;

/// Default SP5 Brh SMU feature mask (openSIL `mSmuClassDflts.SmuFeatureControl`
/// and V241 `AmdNbioDxe` `0x8b5c`), including `FEATURE_CPPC` (bit 22),
/// DF C-states (bit 19), and clock gating (bit 20).
pub const DEFAULT_FEATURES: u32 = 0x7adb_4fff;

/// Default SP5 Brh extended SMU feature mask (`SmuFeatureControlExt`).
pub const DEFAULT_FEATURES_EXT: u32 = 0x0000_0001;

/// Enable SMU firmware features on a Brh socket. Call on the BSP before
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
    use crate::smu::{model::SmuModel, response};

    #[test]
    fn enable_features_sends_three_feature_words() {
        let m = SmuModel::new(MAILBOX, response::OK);
        let smu = m.smu(ID_LIMIT);
        enable_features(&smu, DEFAULT_FEATURES, DEFAULT_FEATURES_EXT, 0).unwrap();
        assert_eq!(m.ids(), [ENABLE_SMU_FEATURES]);
        assert_eq!(
            m.sent.borrow()[0].1,
            [DEFAULT_FEATURES, DEFAULT_FEATURES_EXT, 0, 0, 0, 0]
        );
    }

    #[test]
    fn late_init_messages_send_expected_operands() {
        let m = SmuModel::new(MAILBOX, response::OK);
        let smu = m.smu(ID_LIMIT);
        fll_btc(&smu).unwrap();
        set_sync_flood_to_apml(&smu, true).unwrap();
        enable_hsmp_interrupts(&smu).unwrap();
        assert_eq!(
            m.ids(),
            [FLL_BTC, SET_SYNC_FLOOD_TO_APML, ENABLE_HSMP_INTERRUPTS]
        );
        let sent = m.sent.borrow();
        assert_eq!(sent[0].1, [0; 6]);
        assert_eq!(sent[1].1, [1, 0, 0, 0, 0, 0]);
        assert_eq!(sent[2].1, [0; 6]);
    }
}
