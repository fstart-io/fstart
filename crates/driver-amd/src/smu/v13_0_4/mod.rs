// SPDX-License-Identifier: MIT OR Apache-2.0
//! SMU v13.0.4, the Phoenix die's BIOS mailbox (openSIL `SmuPhx`, AGESA
//! AmdNbioSmuV13). Only the response register moved from V10; the message
//! numbers are their own namespace (the OS driver's channel is another
//! one). The common transport is [`super::Smu`] with [`MAILBOX`].
//!
//! The vendor and openSIL clear the previous response without waiting for
//! it to be nonzero; the mailbox waits for it first, as coreboot does
//! ([`Mailbox::wait_before`]). After the PSP's ABL the response holds the
//! last message's status.
//!
//! The BIOS's power management init is openSIL's `SmuInitPhx.c` and
//! `SmuPkgTypeFixups.c` (3mdeb `68ea1160`) as they ran on the Framework 16
//! lab unit, with openSIL's default inputs (`SmuClassDflts.c`): after the
//! PCIe training [`plan`] and [`upload`] (the [`pptable`]), after the AP
//! launch [`after_ccx`] (the PMFW features and the calibrations). Only the
//! FP7, FP7r2 and FP8 packages of Phoenix and Hawk Point are taken;
//! Phoenix2, Hawk Point2 and AM5 set other features ([`Unsupported`]).
use crate::ccx::phx::{Package, Silicon};
use crate::ccx::pm::CacWeights;
use crate::smn::{SmnAccess, SmnReg};
use crate::smu::{ARGUMENT_COUNT, Error, Mailbox, SmuMessages};
use tock_registers::interfaces::Readable;

pub mod power;
mod pptable;
use pptable::FanPolicy;
use pptable::PpTable;

pub const MESSAGE: SmnReg = SmnReg::new(0x03b1_0528);
pub const RESPONSE: SmnReg = SmnReg::new(0x03b1_0578);
pub const ARGUMENTS: SmnReg = SmnReg::new(0x03b1_0998);
pub use crate::smu::TEST;
/// The PMFW's expected BIOS interface (`SMU_PP_TABLE`) version.
pub const GET_BIOS_IF_VERSION: u32 = 0x03;
/// The CPU name string, dword `argument 0` ([`crate::ccx::brand::read`]).
pub const GET_NAME: u32 = 0x04;
/// S3Entry, no arguments: the SMU enters the sleep state the FCH is armed
/// for (S3, S4 and S5 alike). The FW16 vendor's SLP_TYP handler
/// (FchSmmDispatcher `219c`) and coreboot (`SMC_MSG_S3ENTRY`) send it.
pub const S3_ENTRY: u32 = 0x0b;
/// The PMFW features to enable: standard, extended and 64 bits
/// ([`Features`]).
pub const ENABLE_SMU_FEATURES: u32 = 0x05;
/// Core CAC weight `argument 0`: low dword in argument 0, high in 1.
pub const READ_CORE_CAC_WEIGHT: u32 = 0x0a;
/// The DRAM address of the next table transfer (32 bits).
pub const SET_BIOS_DRAM_ADDR: u32 = 0x0d;
/// Register the reserved DRAM buffer for SMU tools / `amd_pmc` S0i3
/// telemetry (`args[0]` = low dword, `args[1]` = high dword).
pub const SET_TOOLS_DRAM_ADDR: u32 = 0x0e;
/// Copy table `argument 0` (0: the [`pptable`], 3: a GPIO table) from
/// DRAM; the response comes when the copy is done.
pub const TRANSFER_TABLE_DRAM_TO_SMU: u32 = 0x10;
/// The CPU boot-time DC calibration: `vid | margin << 8`.
pub const DC_BTC: u32 = 0x13;
/// Sustained power (STAPM) limit in mW.
pub const SET_STAPM_LIMIT: u32 = 0x14;
/// Fast PPT limit in mW.
pub const SET_PPT_FAST_LIMIT: u32 = 0x15;
/// Slow PPT limit in mW.
pub const SET_PPT_SLOW_LIMIT: u32 = 0x16;
pub const VDDCR_SOC_DC_BTC: u32 = 0x41;
/// Set VDD_OFF VID (`SMC_MSG_SetVddOffVid`).
pub const SET_VDD_OFF_VID: u32 = 0x46;
/// Initialize MMHUB power gating and its RENG save/restore engine
/// (`SMC_MSG_PowerGateMmHub`, message `0x4e`, required for S0i3 FB restore).
pub const POWER_GATE_MMHUB: u32 = 0x4e;
/// The CCX L3 FLL boot-time calibration.
pub const FLL_BOOT_TIME_CALIBRATION: u32 = 0x4f;
/// Register the reserved DRAM buffer for SMU Smart Trace Buffer (STB)
/// spill-to-DRAM (`SMC_MSG_SetS2dAddr`, `args[0]` = low dword, `args[1]` =
/// high dword, `args[2]` = byte size).
pub const SET_S2D_ADDR: u32 = 0x53;
/// The S0i3 PME turn-off delay, ms (0: the PMFW's default).
pub const SET_S0I3_PME_TURN_OFF_DELAY: u32 = 0x54;
/// The fused sustained power and TjMax: `watts << 16 | ...`.
pub const GET_SUSTAINED_POWER_AND_THM_LIMIT: u32 = 0x5f;
/// Messages at or above this count are rejected by the firmware (openSIL
/// `SMC_Message_Count_PHX`).
pub const MESSAGE_COUNT: u32 = 0x69;
pub const MAILBOX: Mailbox = Mailbox {
    message: MESSAGE,
    response: RESPONSE,
    arguments: ARGUMENTS,
    wait_before: true,
};

/// The PMFW feature bits (openSIL `FEATURE_*_BIT`): bit `n` of the
/// standard mask below 32, of the extended one from 32.
pub mod feature {
    pub const CCLK_DPM: u32 = 0;
    pub const FAN_CONTROLLER: u32 = 1;
    pub const FIT: u32 = 6;
    pub const CSTATE_BOOST: u32 = 11;
    pub const FCLK_DPM: u32 = 12;
    pub const ISP_DPM: u32 = 18;
    pub const GFX_DPM: u32 = 20;
    pub const ZSTATES: u32 = 27;
    pub const WHISPER_MODE: u32 = 28;
    pub const SMU_LOW_POWER: u32 = 33;
    pub const PSI: u32 = 36;
    pub const STAPM: u32 = 39;
    pub const S0I3: u32 = 40;
    pub const DF_CSTATES: u32 = 48;
    pub const CC6: u32 = 53;
    pub const DS_HSPCLK: u32 = 56;
}

/// The PMFW features [`ENABLE_SMU_FEATURES`] takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Features {
    pub standard: u32,
    pub extended: u32,
    pub ext64: u32,
}
impl Features {
    /// openSIL `FP8_SMU_FEATURES_ENABLE_*_DEFAULT`, which FP7 and FP7r2
    /// start from too.
    pub const FP8: Self = Self {
        standard: 0xfbeb_ffff,
        extended: 0x07a5_f2f1,
        ext64: 0,
    };
    pub fn set(&mut self, bit: u32, on: bool) {
        let mask = if bit < 32 {
            &mut self.standard
        } else {
            &mut self.extended
        };
        let bit = 1 << (bit % 32);
        if on {
            *mask |= bit;
        } else {
            *mask &= !bit;
        }
    }
}

/// A part whose PMFW features openSIL sets another way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unsupported;

/// The boot-time DC calibration (openSIL `SmuFixupPlatformConfigFP8`:
/// VID 0x97, no margin).
const DC_BTC_VID: u32 = 0x97;

/// The SMU init's inputs and outputs: the table to upload and the
/// features [`after_ccx`] enables.
pub struct Plan {
    pub table: PpTable,
    pub features: Features,
    /// The fused sustained power and TjMax ([`GET_SUSTAINED_POWER_AND_THM_LIMIT`]).
    pub tdp_tjmax: u32,
}

/// openSIL `PopulatePPTable` and `SmuFixupPlatformConfig` for `silicon` in
/// `package`, with openSIL's default inputs and table `version`: the
/// default table, the FP8 features and fan policy by the fused TDP, the
/// package's and the silicon's fixups. `smn` reads the GFX fuse
/// (SMN 0x5DA78) on Phoenix. `fch_iomux_19_20` is the IOMUX function of
/// FCH pads 19 and 20, which PMFW writes back on S0i3 exit.
pub fn plan(
    smu: &impl SmuMessages,
    smn: &impl SmnAccess,
    silicon: Silicon,
    package: Package,
    version: u32,
    config: &power::Config,
    fch_iomux_19_20: [u8; 2],
) -> Result<Result<Plan, Unsupported>, Error> {
    use pptable::*;
    let phoenix1 = matches!(
        silicon,
        Silicon::PhoenixA0 | Silicon::PhoenixA1 | Silicon::PhoenixA2
    );
    let hawk_point1 = silicon == Silicon::HawkPointA2;
    if !(phoenix1 || hawk_point1) || package == Package::Am5 {
        return Ok(Err(Unsupported));
    }
    let mut table = PpTable::opensil_default(version);
    // PopulatePPTable with SmuClassDflts: the nonzero inputs.
    config.apply(&mut table);
    table.set(FCH_IOMUX_19_20, fch_iomux_19_20);
    table.set(CORE_COUNT_CONTROL_EN, 1);
    table.set(STB_VERBOSITY_LEVEL, 2);
    table.set(PSI_DECAY_CONDITION_OVERRIDE, 1);
    table.set(PSI_DECAY_CONDITION, [7, 7, 7]);

    // SmuFixupPlatformConfigFP8, for every package here.
    let mut features = Features::FP8;
    let mut args = [0; ARGUMENT_COUNT];
    smu.send(GET_SUSTAINED_POWER_AND_THM_LIMIT, &mut args)?;
    let tdp_tjmax = args[0];
    if let Some(fan) = fan_policy(tdp_tjmax) {
        table.set_fan(&fan);
    }
    if matches!(package, Package::Fp8 | Package::Fp7 | Package::Fp7r2) {
        features.set(feature::SMU_LOW_POWER, true);
    }

    // SmuFixupPlatformConfig, with the Z-states off and S0i3,
    // HSPCLK deep sleep, FCLK DPM and STAPM on.
    features.set(feature::CCLK_DPM, true);
    features.set(feature::ZSTATES, false);
    features.set(feature::S0I3, true);
    features.set(feature::DS_HSPCLK, true);
    features.set(feature::FCLK_DPM, true);
    features.set(feature::STAPM, true);
    if phoenix1 {
        let fuse: SmnReg = SmnReg::new(0x0005_da78);
        let fuse = smn.reg(fuse).get();
        features.set(feature::CSTATE_BOOST, false);
        features.set(feature::ISP_DPM, true);
        features.set(feature::GFX_DPM, true);
        table.set(GFX_CLK_SOURCE, 1);
        table.set(GFXCLK_INIT_FREQ, 800);
        table.set(VDDM_CLDO_FAST_STARTUP_EN, 0);
        if (fuse >> 18) & 0x7f == 0x33 {
            table.set(CORE_DLDO_PSM_MARGIN, (-20i16) as u16);
            table.set(GFXCLK_FMIN_OVERRIDE, 600);
        } else {
            features.set(feature::FIT, true);
        }
    }
    if hawk_point1 && matches!(package, Package::Fp7 | Package::Fp7r2) {
        table.set(APCC_ENABLE, 0);
    }
    // SmuInitAfterCcxDonePhx: the DF C-states follow the CPU's C-states
    // (AmdFabricCstate auto, AmdCStateMode on).
    features.set(feature::DF_CSTATES, true);
    Ok(Ok(Plan {
        table,
        features,
        tdp_tjmax,
    }))
}

/// openSIL `DefaultFP7FP8FanTable`: the fan policy of a fused TDP/TjMax.
fn fan_policy(tdp_tjmax: u32) -> Option<FanPolicy> {
    let (high, pwm_medium, pwm_high) = match tdp_tjmax {
        0x0f_0000 => (66, 8, 10),
        0x1c_0000 => (76, 8, 13),
        0x1e_0000 => (77, 8, 14),
        0x23_0000 => (81, 10, 18),
        0x2d_0000 => (72, 10, 38),
        0x36_0000 => (79, 10, 45),
        0x14_0000 => (71, 8, 8),
        _ => return None,
    };
    Some(FanPolicy {
        hysteresis: 4,
        temperatures: [50, 51, high, 105],
        pwm: [0, pwm_medium, pwm_high],
        frequency: 0,
        polarity: 1,
    })
}

/// The second half of openSIL `SmuInitAfterPcieTrainingDonePhx`: the PMFW
/// copies the table at `address` (DRAM below 4 GiB, immutable until this
/// returns).
pub fn upload(smu: &impl SmuMessages, address: u32) -> Result<(), Error> {
    upload_table(smu, 0, address)
}

/// Transfer table `table_id` (0: PPTable, 3: `$A31` GPIO table) from DRAM
/// `address` below 4 GiB to the PMFW.
fn upload_table(smu: &impl SmuMessages, table_id: u32, address: u32) -> Result<(), Error> {
    crate::smu::send1(smu, SET_BIOS_DRAM_ADDR, address)?;
    crate::smu::send1(smu, TRANSFER_TABLE_DRAM_TO_SMU, table_id)?;
    Ok(())
}

/// Program VDD_OFF VID (`SMC_MSG_SetVddOffVid`, message `0x46`).
pub fn set_vdd_off_vid(smu: &impl SmuMessages, vid: u32) -> Result<(), Error> {
    crate::smu::send1(smu, SET_VDD_OFF_VID, vid)?;
    Ok(())
}

/// Upload the GPIO pairs before enabling SMU features.
pub fn upload_gpio(smu: &impl SmuMessages, address: u32) -> Result<(), Error> {
    upload_table(smu, 3, address)
}

/// Query the running PMFW's expected `SMU_PP_TABLE` version (`0x03`),
/// avoiding silent version mismatches across PMFW releases (e.g. 76.96
/// expects v15, 76.102 expects v18).
pub fn bios_if_version(smu: &impl SmuMessages) -> Option<u32> {
    let mut args = [0; ARGUMENT_COUNT];
    smu.send(GET_BIOS_IF_VERSION, &mut args).ok()?;
    (args[0] != 0).then_some(args[0])
}

/// Register the 4-page zeroed DRAM buffer below 4 GiB for SMU tools /
/// `amd_pmc` S0i3 metrics (`SET_TOOLS_DRAM_ADDR`, message `0x0E`).
pub fn set_tools_dram_addr(smu: &impl SmuMessages, address: u64) -> Result<(), Error> {
    let mut args = [address as u32, (address >> 32) as u32, 0, 0, 0, 0];
    smu.send(SET_TOOLS_DRAM_ADDR, &mut args)
}

/// Register the reserved DRAM buffer for SMU Smart Trace Buffer (STB)
/// spill-to-DRAM (`SMC_MSG_SetS2dAddr`, message `0x53`).
pub fn set_s2d_addr(smu: &impl SmuMessages, address: u64, size: u32) -> Result<(), Error> {
    let mut args = [address as u32, (address >> 32) as u32, size, 0, 0, 0];
    smu.send(SET_S2D_ADDR, &mut args)
}

/// openSIL `SmuInitAfterCcxDonePhx` after the AP launch, with its default
/// inputs: the features but CC6 and PSI, the DC calibration, CC6 and PSI,
/// the FLL calibration, the default S0i3 PME turn-off delay, the VDDCR_SOC
/// calibration.
pub fn after_ccx(smu: &impl SmuMessages, features: Features) -> Result<(), Error> {
    let late = (1 << (feature::CC6 % 32)) | (1 << (feature::PSI % 32));
    let mut args = [
        features.standard,
        features.extended & !late,
        features.ext64,
        0,
        0,
        0,
    ];
    smu.send(ENABLE_SMU_FEATURES, &mut args)?;
    crate::smu::send1(smu, DC_BTC, DC_BTC_VID)?;
    let mut args = [0, features.extended & late, 0, 0, 0, 0];
    smu.send(ENABLE_SMU_FEATURES, &mut args)?;
    crate::smu::send1(smu, FLL_BOOT_TIME_CALIBRATION, 0)?;
    crate::smu::send1(smu, SET_S0I3_PME_TURN_OFF_DELAY, 0)?;
    crate::smu::send1(smu, VDDCR_SOC_DC_BTC, 0)?;
    crate::smu::send1(smu, POWER_GATE_MMHUB, 0)?;
    Ok(())
}

/// openSIL `SmuReadCacWeightsPhx`: the 23 core CAC weights.
pub fn read_cac_weights(smu: &impl SmuMessages) -> Result<CacWeights, Error> {
    (0..23)
        .map(|index| {
            let mut args = [index, 0, 0, 0, 0, 0];
            smu.send(READ_CORE_CAC_WEIGHT, &mut args)?;
            Ok(u64::from(args[1]) << 32 | u64::from(args[0]))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_register() {
        assert_eq!(MAILBOX.response.address(), 0x03b1_0578);
        assert_eq!(MAILBOX.argument(5).address(), 0x03b1_09ac);
    }
}
