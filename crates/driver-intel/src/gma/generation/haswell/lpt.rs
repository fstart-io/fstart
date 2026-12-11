//! Lynx Point-H analog output: the PCH half of VGA on Haswell.
//!
//! The CPU sends pipe A over FDI from DDI E. The PCH receives it on FDI A,
//! times it with transcoder A from the iCLKIP pixel clock and drives the DAC.
//! Lynx Point-LP has no FDI or DAC. Sequences follow Intel's Haswell CRT
//! mode set, as Linux i915 (`intel_crt.c`, `intel_fdi.c`,
//! `intel_pch_refclk.c`) and libgfxinit (`PCH.FDI`, `PCH.VGA`,
//! `PCH.Lynxpoint`) implement it.

use super::HaswellMmio;
use crate::gma::error::GmaError;
use crate::gma::mode::{Mode, ModeFlags};
use crate::gma::panel::SOUTH_CHICKEN2 as SOUTH_CHICKEN2_REG;
use crate::gma::regs::{
    FDI_RX_CTL, FDI_RX_IIR, FDI_RX_MISC, FDI_RX_TUSIZE1, PCH_ADPA, PCH_TRANSCODER_SELECT,
    PIXCLK_GATE, SBI_CTL_STAT, SBI_GEN0, SBI_SSCAUXDIV, SBI_SSCCTL, SBI_SSCDIVINTPHASE,
    SOUTH_CHICKEN2, TRANS_CHICKEN2, TRANS_CONF,
};
use core::marker::PhantomData;
use tock_registers::{LocalRegisterCopy, RegisterLongName, fields::FieldValue};

const SBI_ADDR: usize = 0xc6000;
const SBI_DATA: usize = 0xc6004;
const SBI_CTL_STAT_REG: usize = 0xc6008;
const PIXCLK_GATE_REG: usize = 0xc6020;
const PCH_ADPA_REG: usize = 0xe1100;

/// PCH transcoder A timings (`TRANS_HTOTAL_A` .. `TRANS_VSYNC_A`, then
/// `TRANS_VSYNCSHIFT_A` at +0x28), laid out like the CPU transcoder's.
const PCH_TRANS_TIMING: usize = 0xe0000;
const TRANS_TIMING_OFFSETS: [usize; 7] = [0x00, 0x04, 0x08, 0x0c, 0x10, 0x14, 0x28];
const PCH_TRANSACONF: usize = 0xf0008;
const TRANSA_CHICKEN2: usize = 0xf0064;

/// FDI receiver A.
const FDI_RX_CTL_A: usize = 0xf000c;
const FDI_RX_MISC_A: usize = 0xf0010;
const FDI_RX_IIR_A: usize = 0xf0014;
const FDI_RX_IMR_A: usize = 0xf0018;
const FDI_RX_TUSIZE1_A: usize = 0xf0030;

const SBI_TIMEOUT_US: u32 = 100_000;
const MPHY_RESET_TIMEOUT_US: u32 = 100;
const TRANS_ON_TIMEOUT_US: u32 = 100_000;
const TRANS_OFF_TIMEOUT_US: u32 = 50_000;

const RX_ENABLE: u32 = FDI_RX_CTL::FDI_RX_ENABLE::SET.value;
const RX_AUTO_TRAIN: u32 = FDI_RX_CTL::FDI_AUTO_TRAIN::SET.value;
const RX_PLL_ENABLE: u32 = FDI_RX_CTL::FDI_PLL_ENABLE::SET.value;
const RX_PCDCLK: u32 = FDI_RX_CTL::RAWCLK_TO_PCDCLK_SEL::SET.value;
const RX_LANES_POWERED_DOWN: u32 =
    FDI_RX_MISC::FDI_RX_PWRDN_LANE1.val(2).value | FDI_RX_MISC::FDI_RX_PWRDN_LANE0.val(2).value;
const RX_LANES_POWER_MASK: u32 =
    FDI_RX_MISC::FDI_RX_PWRDN_LANE1.val(3).value | FDI_RX_MISC::FDI_RX_PWRDN_LANE0.val(3).value;
const IIR_LOCKS: u32 = FDI_RX_IIR::INTERLANE_ALIGNMENT::SET.value
    | FDI_RX_IIR::SYMBOL_LOCK::SET.value
    | FDI_RX_IIR::BIT_LOCK::SET.value;

// ---------------------------------------------------------------------------
// Sideband (IOSF) access to the iCLK and FDI mPHY
// ---------------------------------------------------------------------------

/// Sideband endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sbi {
    /// Integrated clock: CLKOUT_DP and the iCLKIP pixel clock.
    Iclk,
    /// FDI receiver mPHY.
    Mphy,
}

/// A sideband register: endpoint, offset and bitfields `R`. Accesses read
/// into a [`LocalRegisterCopy`] and write it back, like an EC or PMH7
/// register, because each one is a fallible mailbox transaction.
struct SbiRegister<R: RegisterLongName> {
    endpoint: Sbi,
    offset: u16,
    _fields: PhantomData<R>,
}

impl<R: RegisterLongName> Clone for SbiRegister<R> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<R: RegisterLongName> Copy for SbiRegister<R> {}

impl<R: RegisterLongName> SbiRegister<R> {
    const fn iclk(offset: u16) -> Self {
        Self {
            endpoint: Sbi::Iclk,
            offset,
            _fields: PhantomData,
        }
    }

    const fn mphy(offset: u16) -> Self {
        Self {
            endpoint: Sbi::Mphy,
            offset,
            _fields: PhantomData,
        }
    }
}

/// CLKOUT_DP spread divider, dither and control.
const SSCDIVINTPHASE: SbiRegister<SBI_SSCDIVINTPHASE::Register> = SbiRegister::iclk(0x0200);
const SSCDITHPHASE: SbiRegister<()> = SbiRegister::iclk(0x0204);
const SSCCTL: SbiRegister<SBI_SSCCTL::Register> = SbiRegister::iclk(0x020c);
/// iCLKIP divider, control and final divider.
const SSCDIVINTPHASE6: SbiRegister<SBI_SSCDIVINTPHASE::Register> = SbiRegister::iclk(0x0600);
const SSCCTL6: SbiRegister<SBI_SSCCTL::Register> = SbiRegister::iclk(0x060c);
const SSCAUXDIV6: SbiRegister<SBI_SSCAUXDIV::Register> = SbiRegister::iclk(0x0610);
/// CLKOUT_DP buffer on Lynx Point-H.
const DBUFF0: SbiRegister<SBI_GEN0::Register> = SbiRegister::iclk(0x2a00);

fn sbi_access<M: HaswellMmio>(
    mmio: &mut M,
    endpoint: Sbi,
    register: u16,
    write: Option<u32>,
) -> Result<u32, GmaError> {
    let busy = SBI_CTL_STAT::BUSY::SET.value;
    if !mmio.poll_mask(SBI_CTL_STAT_REG, busy, 0, SBI_TIMEOUT_US) {
        return Err(GmaError::HardwareError);
    }
    mmio.write32(SBI_ADDR, u32::from(register) << 16);
    mmio.write32(SBI_DATA, write.unwrap_or(0));
    let command = match (endpoint, write.is_some()) {
        (Sbi::Iclk, false) => SBI_CTL_STAT::DESTINATION::Iclk + SBI_CTL_STAT::OPCODE::ConfigRead,
        (Sbi::Iclk, true) => SBI_CTL_STAT::DESTINATION::Iclk + SBI_CTL_STAT::OPCODE::ConfigWrite,
        (Sbi::Mphy, false) => SBI_CTL_STAT::DESTINATION::Mphy + SBI_CTL_STAT::OPCODE::IoRead,
        (Sbi::Mphy, true) => SBI_CTL_STAT::DESTINATION::Mphy + SBI_CTL_STAT::OPCODE::IoWrite,
    };
    mmio.write32(SBI_CTL_STAT_REG, (command + SBI_CTL_STAT::BUSY::SET).value);
    if !mmio.poll_mask(SBI_CTL_STAT_REG, busy, 0, SBI_TIMEOUT_US) {
        return Err(GmaError::HardwareError);
    }
    let status =
        LocalRegisterCopy::<u32, SBI_CTL_STAT::Register>::new(mmio.read32(SBI_CTL_STAT_REG));
    if !status.matches_all(SBI_CTL_STAT::RESPONSE::Success) {
        return Err(GmaError::HardwareError);
    }
    Ok(if write.is_some() {
        0
    } else {
        mmio.read32(SBI_DATA)
    })
}

fn sbi_read<M: HaswellMmio, R: RegisterLongName>(
    mmio: &mut M,
    register: SbiRegister<R>,
) -> Result<LocalRegisterCopy<u32, R>, GmaError> {
    sbi_access(mmio, register.endpoint, register.offset, None).map(LocalRegisterCopy::new)
}

fn sbi_write<M: HaswellMmio, R: RegisterLongName>(
    mmio: &mut M,
    register: SbiRegister<R>,
    value: u32,
) -> Result<(), GmaError> {
    sbi_access(mmio, register.endpoint, register.offset, Some(value)).map(|_| ())
}

fn sbi_modify<M: HaswellMmio, R: RegisterLongName>(
    mmio: &mut M,
    register: SbiRegister<R>,
    fields: FieldValue<u32, R>,
) -> Result<(), GmaError> {
    let mut value = sbi_read(mmio, register)?;
    value.modify(fields);
    sbi_write(mmio, register, value.get())
}

// ---------------------------------------------------------------------------
// CLKOUT_DP and the FDI mPHY
// ---------------------------------------------------------------------------

/// WaMPhyProgramming:hsw, the FDI mPHY settings: `(register, clear, set)`
/// for both FDI lanes (0x20xx and 0x21xx). Intel documents values, not
/// fields, for these.
const FDI_MPHY: [(u16, u32, u32); 15] = [
    (0x8008, 0xff << 24, 0x12 << 24),
    (0x2008, 0, 1 << 11),
    (0x2108, 0, 1 << 11),
    (0x206c, 0, (1 << 24) | (1 << 21) | (1 << 18)),
    (0x216c, 0, (1 << 24) | (1 << 21) | (1 << 18)),
    (0x2080, 7 << 13, 5 << 13),
    (0x2180, 7 << 13, 5 << 13),
    (0x208c, 0xff, 0x1c),
    (0x218c, 0xff, 0x1c),
    (0x2098, 0xff << 16, 0x1c << 16),
    (0x2198, 0xff << 16, 0x1c << 16),
    (0x20c4, 0, 1 << 27),
    (0x21c4, 0, 1 << 27),
    (0x20ec, 0xf << 28, 4 << 28),
    (0x21ec, 0xf << 28, 4 << 28),
];

/// Pulse the FDI mPHY's sideband reset.
fn reset_fdi_mphy<M: HaswellMmio>(mmio: &mut M) -> Result<(), GmaError> {
    let ctl = SOUTH_CHICKEN2::FDI_MPHY_IOSFSB_RESET_CTL::SET.value;
    let status = SOUTH_CHICKEN2::FDI_MPHY_IOSFSB_RESET_STATUS::SET.value;
    mmio.update32(SOUTH_CHICKEN2_REG, 0, ctl);
    let asserted = mmio.poll_mask(SOUTH_CHICKEN2_REG, status, status, MPHY_RESET_TIMEOUT_US);
    mmio.update32(SOUTH_CHICKEN2_REG, ctl, 0);
    let released = mmio.poll_mask(SOUTH_CHICKEN2_REG, status, 0, MPHY_RESET_TIMEOUT_US);
    if asserted && released {
        Ok(())
    } else {
        Err(GmaError::HardwareError)
    }
}

/// Run CLKOUT_DP, the 135 MHz spread reference of SPLL, unbent and with
/// spread, and set up the FDI mPHY (Linux `lpt_init_pch_refclk` with FDI).
/// Lynx Point-H only.
pub(super) fn enable_clkout_dp_for_fdi<M: HaswellMmio>(mmio: &mut M) -> Result<(), GmaError> {
    // No bend: 135 MHz exactly (Linux `lpt_bend_clkout_dp(0)`).
    sbi_write(mmio, SSCDITHPHASE, 0)?;
    sbi_modify(
        mmio,
        SSCDIVINTPHASE,
        SBI_SSCDIVINTPHASE::DIR::CLEAR
            + SBI_SSCDIVINTPHASE::INCVAL.val(0)
            + SBI_SSCDIVINTPHASE::DIVSEL.val(0x12)
            + SBI_SSCDIVINTPHASE::PROPAGATE::SET,
    )?;

    sbi_modify(
        mmio,
        SSCCTL,
        SBI_SSCCTL::DISABLE::CLEAR + SBI_SSCCTL::PATHALT::SET,
    )?;
    mmio.delay_us(24);
    sbi_modify(mmio, SSCCTL, SBI_SSCCTL::PATHALT::CLEAR)?;

    reset_fdi_mphy(mmio)?;
    for (offset, clear, set) in FDI_MPHY {
        let register = SbiRegister::<()>::mphy(offset);
        let value = sbi_read(mmio, register)?.get();
        sbi_write(mmio, register, (value & !clear) | set)?;
    }

    sbi_modify(mmio, DBUFF0, SBI_GEN0::CFG_BUFFENABLE_DISABLE::SET)
}

// ---------------------------------------------------------------------------
// iCLKIP: the PCH pixel clock
// ---------------------------------------------------------------------------

/// iCLK virtual root frequency in kHz (172.8 GHz = 2.7 GHz x 64 phases).
const ICLK_VIRTUAL_ROOT_KHZ: u64 = 172_800_000;
const ICLK_PI_RANGE: u64 = 64;

/// iCLKIP divider for one pixel clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct IclkIp {
    divsel: u8,
    phaseinc: u8,
    auxdiv: u8,
}

impl IclkIp {
    /// The divider nearest to `clock_khz`. Clocks near 20 MHz overflow the
    /// 7-bit integer divider and take the extra divide by two.
    pub(crate) const fn for_clock(clock_khz: u32) -> Option<Self> {
        if clock_khz == 0 {
            return None;
        }
        let mut auxdiv = 0;
        while auxdiv < 2 {
            let divisor = (clock_khz as u64) << auxdiv;
            let desired = (ICLK_VIRTUAL_ROOT_KHZ + divisor / 2) / divisor;
            let integer = desired / ICLK_PI_RANGE;
            if integer < 2 {
                return None;
            }
            if integer - 2 <= 0x7f {
                return Some(Self {
                    divsel: (integer - 2) as u8,
                    phaseinc: (desired % ICLK_PI_RANGE) as u8,
                    auxdiv,
                });
            }
            auxdiv += 1;
        }
        None
    }

    /// The pixel clock this divider produces, in kHz. The CPU transcoder and
    /// its FDI M/N use it, as Linux does, so both ends run the same rate.
    pub(crate) const fn clock_khz(self) -> u32 {
        let desired = (self.divsel as u64 + 2) * ICLK_PI_RANGE + self.phaseinc as u64;
        let divisor = desired << self.auxdiv;
        ((ICLK_VIRTUAL_ROOT_KHZ + divisor / 2) / divisor) as u32
    }
}

/// Gate the pixel clock and stop iCLKIP.
pub(super) fn disable_iclkip<M: HaswellMmio>(mmio: &mut M) -> Result<(), GmaError> {
    mmio.write32(PIXCLK_GATE_REG, 0);
    sbi_modify(mmio, SSCCTL6, SBI_SSCCTL::DISABLE::SET)
}

/// Program iCLKIP to `clock` and pass it to the PCH transcoder.
pub(super) fn program_iclkip<M: HaswellMmio>(mmio: &mut M, clock: IclkIp) -> Result<(), GmaError> {
    disable_iclkip(mmio)?;
    sbi_modify(
        mmio,
        SSCDIVINTPHASE6,
        SBI_SSCDIVINTPHASE::DIVSEL.val(u32::from(clock.divsel))
            + SBI_SSCDIVINTPHASE::INCVAL.val(u32::from(clock.phaseinc))
            + SBI_SSCDIVINTPHASE::DIR::CLEAR
            + SBI_SSCDIVINTPHASE::PROPAGATE::SET,
    )?;
    sbi_modify(
        mmio,
        SSCAUXDIV6,
        SBI_SSCAUXDIV::FINALDIV2SEL.val(u32::from(clock.auxdiv)),
    )?;
    sbi_modify(mmio, SSCCTL6, SBI_SSCCTL::DISABLE::CLEAR)?;
    mmio.delay_us(24);
    mmio.write32(PIXCLK_GATE_REG, PIXCLK_GATE::UNGATE::SET.value);
    Ok(())
}

// ---------------------------------------------------------------------------
// FDI receiver A
// ---------------------------------------------------------------------------

/// Receiver setup before link training: lanes powered down, FDI PLL on,
/// switched to the PCD clock.
pub(super) fn rx_pre_train<M: HaswellMmio>(mmio: &mut M, lanes: u8) {
    mmio.write32(
        FDI_RX_MISC_A,
        RX_LANES_POWERED_DOWN
            | (FDI_RX_MISC::TP1_TO_TP2_TIME.val(2) + FDI_RX_MISC::FDI_DELAY.val(0x90)).value,
    );
    mmio.write32(FDI_RX_TUSIZE1_A, FDI_RX_TUSIZE1::TU_SIZE.val(64 - 1).value);
    mmio.update32(FDI_RX_IMR_A, IIR_LOCKS, 0);
    mmio.posting_read(FDI_RX_IMR_A);
    mmio.write32(FDI_RX_IIR_A, IIR_LOCKS);
    // Keep the board's lane wiring, as Linux keeps what firmware set.
    let wiring = mmio.read32(FDI_RX_CTL_A)
        & (FDI_RX_CTL::POLARITY_REVERSED_LPT::SET + FDI_RX_CTL::LINK_REVERSAL_OVERRIDE::SET).value;
    mmio.write32(
        FDI_RX_CTL_A,
        wiring
            | RX_PLL_ENABLE
            | (FDI_RX_CTL::PORT_WIDTH_SEL.val(u32::from(lanes) - 1)
                + FDI_RX_CTL::ENHANCED_FRAMING_ENABLE::SET)
                .value,
    );
    mmio.posting_read(FDI_RX_CTL_A);
    mmio.delay_us(220);
    mmio.update32(FDI_RX_CTL_A, 0, RX_PCDCLK);
}

/// Start the receiver's auto-training and power its lanes up.
pub(super) fn rx_auto_train<M: HaswellMmio>(mmio: &mut M) {
    mmio.update32(FDI_RX_CTL_A, 0, RX_ENABLE | RX_AUTO_TRAIN);
    mmio.posting_read(FDI_RX_CTL_A);
    mmio.delay_us(30);
    mmio.update32(FDI_RX_MISC_A, RX_LANES_POWER_MASK, 0);
    mmio.posting_read(FDI_RX_MISC_A);
    mmio.delay_us(5);
}

/// Stop the receiver; its lanes and PLL stay up.
pub(super) fn rx_disable<M: HaswellMmio>(mmio: &mut M) {
    mmio.update32(FDI_RX_CTL_A, RX_ENABLE | RX_AUTO_TRAIN, 0);
    mmio.posting_read(FDI_RX_CTL_A);
}

/// Power the receiver's lanes down, once DDI E is idle.
pub(super) fn rx_lanes_off<M: HaswellMmio>(mmio: &mut M) {
    mmio.update32(FDI_RX_MISC_A, RX_LANES_POWER_MASK, RX_LANES_POWERED_DOWN);
    mmio.posting_read(FDI_RX_MISC_A);
}

/// Return the receiver to the raw clock and stop its PLL.
pub(super) fn rx_clock_off<M: HaswellMmio>(mmio: &mut M) {
    mmio.update32(FDI_RX_CTL_A, RX_PCDCLK, 0);
    mmio.update32(FDI_RX_CTL_A, RX_PLL_ENABLE, 0);
}

// ---------------------------------------------------------------------------
// PCH transcoder A and the DAC
// ---------------------------------------------------------------------------

/// Copy the CPU transcoder's timings (at `cpu_timing`) to PCH transcoder A
/// and enable it, progressive.
pub(super) fn transcoder_on<M: HaswellMmio>(
    mmio: &mut M,
    cpu_timing: usize,
) -> Result<(), GmaError> {
    for offset in TRANS_TIMING_OFFSETS {
        let value = mmio.read32(cpu_timing + offset);
        mmio.write32(PCH_TRANS_TIMING + offset, value);
    }
    // Timing override; frame start delay 0, as the CPU transcoder's.
    mmio.update32(
        TRANSA_CHICKEN2,
        TRANS_CHICKEN2::FRAME_START_DELAY.val(3).value,
        TRANS_CHICKEN2::TIMING_OVERRIDE::SET.value,
    );
    mmio.write32(PCH_TRANSACONF, TRANS_CONF::ENABLE::SET.value);
    let state = TRANS_CONF::TRANSCODER_STATE::SET.value;
    if mmio.poll_mask(PCH_TRANSACONF, state, state, TRANS_ON_TIMEOUT_US) {
        Ok(())
    } else {
        Err(GmaError::HardwareError)
    }
}

pub(super) fn transcoder_off<M: HaswellMmio>(mmio: &mut M) {
    mmio.update32(PCH_TRANSACONF, TRANS_CONF::ENABLE::SET.value, 0);
    let _ = mmio.poll_mask(
        PCH_TRANSACONF,
        TRANS_CONF::TRANSCODER_STATE::SET.value,
        0,
        TRANS_OFF_TIMEOUT_US,
    );
    mmio.update32(
        TRANSA_CHICKEN2,
        TRANS_CHICKEN2::TIMING_OVERRIDE::SET.value,
        0,
    );
}

/// Enable the DAC with the mode's sync polarities. Lynx Point has one
/// transcoder, so the select bits stay zero.
pub(super) fn dac_on<M: HaswellMmio>(mmio: &mut M, mode: Mode) {
    let mask = (PCH_ADPA::DAC_ENABLE::SET
        + PCH_ADPA::VSYNC_DISABLE::SET
        + PCH_ADPA::HSYNC_DISABLE::SET
        + PCH_ADPA::VSYNC_ACTIVE_HIGH::SET
        + PCH_ADPA::HSYNC_ACTIVE_HIGH::SET)
        .value
        | PCH_TRANSCODER_SELECT::CPT.val(3).value;
    let mut set = PCH_ADPA::DAC_ENABLE::SET.value;
    if mode.flags.contains(ModeFlags::PHSYNC) {
        set |= PCH_ADPA::HSYNC_ACTIVE_HIGH::SET.value;
    }
    if mode.flags.contains(ModeFlags::PVSYNC) {
        set |= PCH_ADPA::VSYNC_ACTIVE_HIGH::SET.value;
    }
    mmio.update32(PCH_ADPA_REG, mask, set);
}

pub(super) fn dac_off<M: HaswellMmio>(mmio: &mut M) {
    mmio.update32(PCH_ADPA_REG, PCH_ADPA::DAC_ENABLE::SET.value, 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dividers from Linux `lpt_compute_iclkip` for common VGA clocks.
    #[test]
    fn iclkip_dividers_round_to_the_nearest_phase() {
        for (clock, divsel, phaseinc, auxdiv) in [
            (25_175, 105, 16, 0),
            (65_000, 39, 34, 0),
            (108_000, 23, 0, 0),
            (148_500, 16, 12, 0),
            (20_000, 65, 32, 1),
        ] {
            assert_eq!(
                IclkIp::for_clock(clock),
                Some(IclkIp {
                    divsel,
                    phaseinc,
                    auxdiv
                }),
                "{clock} kHz"
            );
        }
        // 2.7 GHz / 25 exactly; 148.5 MHz lands 46 kHz low.
        assert_eq!(IclkIp::for_clock(108_000).unwrap().clock_khz(), 108_000);
        assert_eq!(IclkIp::for_clock(148_500).unwrap().clock_khz(), 148_454);
    }
}
