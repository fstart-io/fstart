// SPDX-License-Identifier: MIT OR Apache-2.0
//! Brh's six-argument SMU mailbox (S4056 V241 FchKunlunPei 75d1f350h) and
//! feature enablement (openSIL `SmuInitBrh.c` / `SmuClassDflts.c`, V241
//! `AmdNbioDxe` `0x8b5c`).
use super::Mailbox;
use crate::smn::SmnReg;

pub use super::late::{
    ENABLE_HSMP_INTERRUPTS, ENABLE_SMU_FEATURES, FEATURE_CLOCK_GATING, FLL_BTC,
    SET_SYNC_FLOOD_TO_APML, enable_features, enable_hsmp_interrupts, fll_btc,
    set_sync_flood_to_apml,
};

pub const MAILBOX: Mailbox = Mailbox {
    message: SmnReg::new(0x03b1_0930),
    response: SmnReg::new(0x03b1_097c),
    arguments: SmnReg::new(0x03b1_09c4),
    wait_before: false,
};
pub const ID_LIMIT: u32 = 0x56;

/// LCLK deep-sleep bit in the primary feature word (bit 14).
pub const FEATURE_LCLK_DEEP_SLEEP: u32 = 1 << 14;

/// Default SP5 Brh SMU feature mask (openSIL `mSmuClassDflts.SmuFeatureControl`
/// and V241 `AmdNbioDxe` `0x8b5c`), including `FEATURE_CPPC` (bit 22),
/// DF C-states (bit 19), and clock gating (bit 20).
pub const DEFAULT_FEATURES: u32 = 0x7adb_4fff;

/// Default SP5 Brh extended SMU feature mask (`SmuFeatureControlExt`).
pub const DEFAULT_FEATURES_EXT: u32 = 0x0000_0001;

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
