// SPDX-License-Identifier: MIT OR Apache-2.0
//! The late-init SMU messages shared by SMU v13 (Genoa, Siena) and Brh
//! (Turin): enabling firmware features, FLL boot-time calibration, the
//! APML sync-flood policy and HSMP interrupts. The mailbox registers and
//! default feature masks differ per version ([`super::v13`], [`super::brh`]);
//! the message ids and operands are the same.

use super::{Error, SmuMessages, send1};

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

/// Enable SMU firmware features. Call on the BSP before reading CPPC
/// capability MSRs (`0xC001_02B0`) for ACPI `_CPC`.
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
