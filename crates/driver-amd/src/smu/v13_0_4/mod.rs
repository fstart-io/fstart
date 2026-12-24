// SPDX-License-Identifier: MIT OR Apache-2.0
//! SMU v13.0.4, the Phoenix die's BIOS mailbox. Only the response register
//! moved from V10; the message numbers are their own namespace (the OS
//! driver's channel is another one). The common transport is
//! [`super::Smu`] with [`MAILBOX`].
//!
//! The vendor firmware clears the previous response without waiting for
//! it to be nonzero; the mailbox waits for it first
//! ([`Mailbox::wait_before`]). After the PSP's ABL the response holds the
//! last message's status.
//!
//! The power management init: after the PCIe training [`plan`] and
//! [`upload`] (the [`pptable`]), after the AP launch [`after_ccx`] (the
//! PMFW features and the calibrations). Only the FP7, FP7r2 and FP8
//! packages of Phoenix and Hawk Point are taken; Phoenix2, Hawk Point2 and
//! AM5 set other features ([`PlanError::Unsupported`]).
use crate::ccx::phx::{Package, Silicon};
use crate::ccx::pm::{self, CacWeights};
use crate::smn::{SmnAccess, SmnReg};
use crate::smu::{ARGUMENT_COUNT, Error, Mailbox, SmuMessages};
use tock_registers::{interfaces::Readable, register_bitfields};

pub mod power;
mod pptable;
use pptable::{FanTable, PpTable};

/// The PMFW's expected BIOS interface (`SMU_PP_TABLE`) version.
const GET_BIOS_IF_VERSION: u32 = 0x03;
/// The CPU name string, dword `argument 0` ([`crate::ccx::brand::read`]).
pub const GET_NAME: u32 = 0x04;
/// S3Entry, no arguments: the SMU enters the sleep state the FCH is armed
/// for (S3, S4 and S5 alike). The vendor firmware's SLP_TYP handler sends
/// it.
pub const S3_ENTRY: u32 = 0x0b;
/// The PMFW features to enable: standard, extended and 64 bits
/// ([`Features`]).
const ENABLE_SMU_FEATURES: u32 = 0x05;
/// Core CAC weight `argument 0`: low dword in argument 0, high in 1.
const READ_CORE_CAC_WEIGHT: u32 = 0x0a;
/// The DRAM address of the next table transfer (32 bits).
const SET_BIOS_DRAM_ADDR: u32 = 0x0d;
/// Register the reserved DRAM buffer for SMU tools / the OS PMC driver's S0i3
/// telemetry (`args[0]` = low dword, `args[1]` = high dword).
const SET_TOOLS_DRAM_ADDR: u32 = 0x0e;
/// Copy table `argument 0` (0: the [`pptable`], 3: a GPIO table) from
/// DRAM; the response comes when the copy is done.
const TRANSFER_TABLE_DRAM_TO_SMU: u32 = 0x10;
/// The CPU boot-time DC calibration: `vid | margin << 8`.
const DC_BTC: u32 = 0x13;
/// Sustained power (STAPM) limit in mW.
const SET_STAPM_LIMIT: u32 = 0x14;
/// Fast PPT limit in mW.
const SET_PPT_FAST_LIMIT: u32 = 0x15;
/// Slow PPT limit in mW.
const SET_PPT_SLOW_LIMIT: u32 = 0x16;
const VDDCR_SOC_DC_BTC: u32 = 0x41;
/// Initialize MMHUB power gating and its RENG save/restore engine
/// (`SMC_MSG_PowerGateMmHub`, message `0x4e`, required for S0i3 FB restore).
const POWER_GATE_MMHUB: u32 = 0x4e;
/// The CCX L3 FLL boot-time calibration.
const FLL_BOOT_TIME_CALIBRATION: u32 = 0x4f;
/// Register the reserved DRAM buffer for SMU Smart Trace Buffer (STB)
/// spill-to-DRAM (`SMC_MSG_SetS2dAddr`, `args[0]` = low dword, `args[1]` =
/// high dword, `args[2]` = byte size).
const SET_S2D_ADDR: u32 = 0x53;
/// The S0i3 PME turn-off delay, ms (0: the PMFW's default).
const SET_S0I3_PME_TURN_OFF_DELAY: u32 = 0x54;
/// The fused sustained power and TjMax: `watts << 16 | ...`.
const GET_SUSTAINED_POWER_AND_THM_LIMIT: u32 = 0x5f;
/// Messages at or above this count are rejected by the firmware.
pub const MESSAGE_COUNT: u32 = 0x69;
pub const MAILBOX: Mailbox = Mailbox {
    message: SmnReg::new(0x03b1_0528),
    response: SmnReg::new(0x03b1_0578),
    arguments: SmnReg::new(0x03b1_0998),
    wait_before: true,
};

register_bitfields![u32,
    /// Argument 0 of [`ENABLE_SMU_FEATURES`], 32 bits: the PMFW features
    /// 0 to 31. Only the ones the init decides are named.
    Standard [
        CCLK_DPM OFFSET(0) NUMBITS(1) [],
        FIT OFFSET(6) NUMBITS(1) [],
        CSTATE_BOOST OFFSET(11) NUMBITS(1) [],
        FCLK_DPM OFFSET(12) NUMBITS(1) [],
        ISP_DPM OFFSET(18) NUMBITS(1) [],
        GFX_DPM OFFSET(20) NUMBITS(1) [],
        ZSTATES OFFSET(27) NUMBITS(1) []
    ],
    /// Argument 1 of [`ENABLE_SMU_FEATURES`], 32 bits: the PMFW features
    /// 32 to 63.
    Extended [
        SMU_LOW_POWER OFFSET(1) NUMBITS(1) [],
        PSI OFFSET(4) NUMBITS(1) [],
        STAPM OFFSET(7) NUMBITS(1) [],
        S0I3 OFFSET(8) NUMBITS(1) [],
        DF_CSTATES OFFSET(16) NUMBITS(1) [],
        CC6 OFFSET(21) NUMBITS(1) [],
        DS_HSPCLK OFFSET(24) NUMBITS(1) []
    ],
    /// SMN 0x5DA78, 32 bits: a fuse word of the GPU. Bits 24:18 are not
    /// publicly named.
    GfxFuse [
        BITS24_18 OFFSET(18) NUMBITS(7) []
    ]
];

const GFX_FUSE: SmnReg<GfxFuse::Register> = SmnReg::new(0x0005_da78);

/// The PMFW features the enable message (0x05) takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Features {
    pub standard: u32,
    pub extended: u32,
    pub ext64: u32,
}
impl Features {
    /// What the FP8 package starts from, and FP7 and FP7r2 too.
    pub const FP8: Self = Self {
        standard: 0xfbeb_ffff,
        extended: 0x07a5_f2f1,
        ext64: 0,
    };
}

/// A table the PMFW copies from DRAM: the argument of the transfer
/// message (0x10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Table {
    /// The BIOS interface table ([`pptable`]).
    BiosInterface = 0,
    /// The GPIO pairs ([`power::Gpios`]).
    Gpio = 3,
}

/// Why [`plan`] has no table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanError {
    /// A part whose PMFW features are set another way.
    Unsupported,
    /// The PMFW did not report the fused power.
    Smu(Error),
}

/// The boot-time DC calibration: VID 0x97, no margin.
const DC_BTC_VID: u32 = 0x97;

/// The SMU init's inputs and outputs: the table to upload and the
/// features [`after_ccx`] enables.
pub struct Plan {
    pub table: PpTable,
    pub features: Features,
    /// The fused sustained power and TjMax, as message 0x5f reports them.
    pub tdp_tjmax: u32,
}

/// The table and the features for `silicon` in `package`, with table
/// `version`: the default table, the FP8 features and fan policy by the
/// fused TDP, the package's and the silicon's fixups. `smn` reads the GFX fuse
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
) -> Result<Plan, PlanError> {
    let phoenix1 = matches!(
        silicon,
        Silicon::PhoenixA0 | Silicon::PhoenixA1 | Silicon::PhoenixA2
    );
    let hawk_point1 = silicon == Silicon::HawkPointA2;
    if !(phoenix1 || hawk_point1) || package == Package::Am5 {
        return Err(PlanError::Unsupported);
    }
    let mut table = PpTable::new(version);
    // The board's inputs, then what every part gets.
    config.apply(&mut table);
    table.fch_iomux_19_20 = fch_iomux_19_20;
    table.core_count_control_en = 1;
    table.stb_verbosity_level = 2;
    table.psi_decay_condition = [7, 7, 7];

    // The fan policy of the fused power, for every package here.
    let tdp_tjmax =
        crate::smu::send1(smu, GET_SUSTAINED_POWER_AND_THM_LIMIT, 0).map_err(PlanError::Smu)?;
    if let Some(fan) = fan_policy(tdp_tjmax) {
        table.fan = fan;
    }
    // The Z-states off; CCLK and FCLK DPM, S0i3, HSPCLK deep sleep, STAPM
    // and the SMU's low-power state on; the DF C-states follow the CPU's
    // C-states.
    let mut standard = Standard::CCLK_DPM::SET + Standard::ZSTATES::CLEAR + Standard::FCLK_DPM::SET;
    let extended = Extended::S0I3::SET
        + Extended::DS_HSPCLK::SET
        + Extended::STAPM::SET
        + Extended::DF_CSTATES::SET
        + Extended::SMU_LOW_POWER::SET;
    if phoenix1 {
        let fuse = smn.reg(GFX_FUSE).extract();
        standard += Standard::CSTATE_BOOST::CLEAR + Standard::ISP_DPM::SET + Standard::GFX_DPM::SET;
        table.gfx_clk_source = 1;
        table.gfxclk_init_freq = 800.into();
        table.vddm_cldo_fast_startup_en = 0;
        if fuse.read(GfxFuse::BITS24_18) == 0x33 {
            table.core_dldo_psm_margin = (-20).into();
            table.gfxclk_fmin_override = 600.into();
        } else {
            standard += Standard::FIT::SET;
        }
    }
    if hawk_point1 && matches!(package, Package::Fp7 | Package::Fp7r2) {
        table.apcc_enable = 0;
    }
    Ok(Plan {
        table,
        features: Features {
            standard: standard.modify(Features::FP8.standard),
            extended: extended.modify(Features::FP8.extended),
            ext64: Features::FP8.ext64,
        },
        tdp_tjmax,
    })
}

/// The fan policy of a fused TDP/TjMax in an FP7 or FP8 package. The
/// PMFW's answer is matched whole: one with anything in its low half
/// takes no policy, and `FanTable_Override` stays 0.
fn fan_policy(tdp_tjmax: u32) -> Option<FanTable> {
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
    Some(FanTable {
        enable: 1,
        hysteresis: 4,
        temperatures: [50, 51, high, 105],
        pwm: [0, pwm_medium, pwm_high],
        frequency: 0,
        polarity: 1,
    })
}

/// The PMFW copies `table` from `address` (DRAM below 4 GiB, immutable
/// until this returns): the BIOS interface table after the PCIe training,
/// the GPIO pairs before the features are enabled.
pub fn upload(smu: &impl SmuMessages, table: Table, address: u32) -> Result<(), Error> {
    crate::smu::send1(smu, SET_BIOS_DRAM_ADDR, address)?;
    crate::smu::send1(smu, TRANSFER_TABLE_DRAM_TO_SMU, table as u32)?;
    Ok(())
}

/// Query the running PMFW's expected `SMU_PP_TABLE` version (`0x03`),
/// avoiding silent version mismatches across PMFW releases (e.g. 76.96
/// expects v15, 76.102 expects v18).
pub fn bios_if_version(smu: &impl SmuMessages) -> Option<u32> {
    let mut args = [0; ARGUMENT_COUNT];
    smu.send(GET_BIOS_IF_VERSION, &mut args).ok()?;
    (args[0] != 0).then_some(args[0])
}

/// Register the 256 KiB-aligned zeroed DRAM buffer below 4 GiB for SMU tools /
/// the OS PMC driver's S0i3 metrics (`SET_TOOLS_DRAM_ADDR`, message `0x0E`).
pub fn set_tools_dram_addr(smu: &impl SmuMessages, address: u64) -> Result<(), Error> {
    crate::smu::send_addr(smu, SET_TOOLS_DRAM_ADDR, address)
}

/// Register the reserved DRAM buffer for SMU Smart Trace Buffer (STB)
/// spill-to-DRAM (`SMC_MSG_SetS2dAddr`, message `0x53`).
pub fn set_s2d_addr(smu: &impl SmuMessages, address: u64, size: u32) -> Result<(), Error> {
    let mut args = [address as u32, (address >> 32) as u32, size, 0, 0, 0];
    smu.send(SET_S2D_ADDR, &mut args)
}

/// After the AP launch: the features but CC6 and PSI, the DC calibration, CC6 and PSI,
/// the FLL calibration, the default S0i3 PME turn-off delay, the VDDCR_SOC
/// calibration.
pub fn after_ccx(smu: &impl SmuMessages, features: Features) -> Result<(), Error> {
    let late = (Extended::CC6::SET + Extended::PSI::SET).value;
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

/// The 23 core CAC weights.
pub fn read_cac_weights(smu: &impl SmuMessages) -> Result<CacWeights, Error> {
    pm::read_weights(smu, READ_CORE_CAC_WEIGHT, 23)
}
