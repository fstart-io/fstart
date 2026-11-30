// SPDX-License-Identifier: MIT OR Apache-2.0
//! Brh's six-argument SMU mailbox (S4056 V241 FchKunlunPei 75d1f350h) and
//! feature enablement (openSIL `SmuInitBrh.c` / `SmuClassDflts.c`, V241
//! `AmdNbioDxe` `0x8b5c`).
use super::{Error, Mailbox, SmuMessages};
use crate::smn::SmnReg;

pub const MAILBOX: Mailbox = Mailbox {
    message: SmnReg::new(0x03b1_0930),
    response: SmnReg::new(0x03b1_097c),
    arguments: SmnReg::new(0x03b1_09c4),
    wait_before: false,
};
pub const ID_LIMIT: u32 = 0x56;

/// `BIOSSMC_MSG_EnableSmuFeatures`: args `[standard, extended, high, 0, 0, 0]`.
pub const ENABLE_SMU_FEATURES: u32 = 0x03;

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
}
