// SPDX-License-Identifier: MIT OR Apache-2.0
//! SMU v13 (AmdNbioSmuV13: Genoa, Siena): its mailbox registers and the
//! message IDs its firmware takes. The S8040's V2.00 AmdNbioPei
//! (`ffcfefc8`) and Genoa's public `SMU/Common/SmuCommon.h` agree on the
//! registers. The common transport is [`super::Smu`] with [`MAILBOX`].

use super::Mailbox;
use crate::smn::SmnReg;

pub use super::late::{
    ENABLE_HSMP_INTERRUPTS, ENABLE_SMU_FEATURES, FEATURE_CLOCK_GATING, FLL_BTC,
    SET_SYNC_FLOOD_TO_APML, enable_features, enable_hsmp_interrupts, fll_btc,
    set_sync_flood_to_apml,
};

pub const MAILBOX: Mailbox = Mailbox {
    message: SmnReg::new(0x03b1_0530),
    response: SmnReg::new(0x03b1_057c),
    arguments: SmnReg::new(0x03b1_09c4),
    wait_before: false,
};

/// GetSmuVersion: the firmware revision in argument 0.
pub const GET_VERSION: u32 = 0x02;

/// Default SP5/SP6 RS SMU feature mask (`SmuFixupPlatformConfigSP5` in Genoa
/// V241 `AmdNbioDxe` `0x9fe0` and Siena V200 `AmdNbioDxe` `0x9adc`), including
/// DF C-states (bit 19), clock gating (bit 20), and `FEATURE_CPPC` (bit 22).
pub const DEFAULT_FEATURES: u32 = 0x0c5b_47ff;

/// Default SP5/SP6 RS extended SMU feature mask (`SmuFeatureControlExt`).
pub const DEFAULT_FEATURES_EXT: u32 = 0x0000_00c2;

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
