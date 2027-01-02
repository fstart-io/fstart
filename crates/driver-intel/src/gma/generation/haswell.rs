use crate::gma::config::OutputConfig;
use crate::gma::ddi::{
    DDI_BUF_CTL_IDLE_STATUS, DP_TP_CTL_REG, DP_TP_STATUS_REG, DdiLaneCount, DdiPort,
    HSW_PORT_CLK_SEL_BASE, calculate_hsw_wrpll, ddi_buf_ctl_dp_rmw, ddi_buf_ctl_hdmi_rmw,
    hsw_ddi_buffer_translations,
};
use crate::gma::dp_aux::{
    DPCD_DOWNSPREAD_CTRL, DPCD_LINK_BW_SET, DPCD_LINK_STATUS, DPCD_RECEIVER_CAPS,
    DPCD_TRAINING_PATTERN_SET, DpLinkRate, LinkStatus, PreEmphasis, ReceiverCaps, TrainSet,
    TrainingPattern, VoltageSwing, haswell_native_aux_read, haswell_native_aux_write,
};
use crate::gma::dp_training::{DpLinkConfig, link_config_candidates, sink_link_config_writes};
use crate::gma::error::GmaError;
use crate::gma::framebuffer::SurfaceConfig;
use crate::gma::generation::{GenerationOps, sealed};
use crate::gma::mmio::{Mmio, delay_us};
use crate::gma::mode::{Mode, ModeFlags};
use crate::gma::panel::{
    BLC_PWM_PCH_CTL1, BLM_PCH_PWM_ENABLE, HaswellBacklightPwmPlan, PanelPowerDelays,
    PanelPowerPortSelect, PanelPowerRegs, PanelRegisterOp, panel_power_control_plan,
    panel_power_sequencer_plan,
};
use crate::gma::pipe::PipeConfig;
use crate::gma::plane::{PlaneAddressModel, PlaneConfig, primary_for_pipe};
use crate::gma::port_detect;
use crate::gma::regs::{PP_CONTROL, PP_STATUS, SPLL_CTL as SPLL_CTL_FIELDS};
use crate::gma::scaler::{self, IronlakePfitRegs, ScalingPolicy};
use crate::gma::types::{Cpu, Generation, Pipe, Port};
use crate::gma::vbt::Vbt;

mod lpt;

const CPU_VGACNTRL: usize = 0x41000;
const VGA_DISPLAY_DISABLE: u32 = 1 << 31;

const IPS_CTL: usize = 0x43408;
const IPS_CTL_ENABLE: u32 = 1 << 31;

const WM_LINETIME_A: usize = 0x45270;
const WM_LINETIME_B: usize = 0x45274;
const WM_LINETIME_C: usize = 0x45278;

const PWR_WELL_CTL_BIOS: usize = 0x45400;
const PWR_WELL_CTL_DRIVER: usize = 0x45404;
const PWR_WELL_CTL_KVMR: usize = 0x45408;
const PWR_WELL_CTL_DEBUG: usize = 0x4540c;
const PWR_WELL_CTL_ENABLE_REQUEST: u32 = 1 << 31;
const PWR_WELL_CTL_STATE_ENABLED: u32 = 1 << 30;

const SPLL_CTL: usize = 0x46020;
const SPLL_CTL_ENABLE: u32 = 1 << 31;
const WRPLL_CTL_1: usize = 0x46040;
const WRPLL_CTL_2: usize = 0x46060;
const WRPLL_CTL_ENABLE: u32 = 1 << 31;

const PORT_CLK_SEL_LCPLL2700: u32 = 0 << 29;
const PORT_CLK_SEL_LCPLL1350: u32 = 1 << 29;
const PORT_CLK_SEL_LCPLL810: u32 = 2 << 29;
const PORT_CLK_SEL_SPLL: u32 = 3 << 29;
const PORT_CLK_SEL_WRPLL1: u32 = 4 << 29;
const PORT_CLK_SEL_WRPLL2: u32 = 5 << 29;
const PORT_CLK_SEL_NONE: u32 = 7 << 29;
const PORT_CLK_SEL_MASK: u32 = 7 << 29;

const TRANSA_CLK_SEL: usize = 0x46140;
const TRANSB_CLK_SEL: usize = 0x46144;
const TRANSC_CLK_SEL: usize = 0x46148;
const TRANS_CLK_SEL_NONE: u32 = 0;
const TRANS_CLK_SEL_DDIB: u32 = 2 << 29;
const TRANS_CLK_SEL_DDIC: u32 = 3 << 29;
const TRANS_CLK_SEL_DDID: u32 = 4 << 29;
const TRANS_CLK_SEL_DDIE: u32 = 5 << 29;

const NDE_RSTWRN_OPT: usize = 0x46408;
const RST_PCH_HANDSHAKE_EN: u32 = 1 << 4;

const PIPESRC_A: usize = 0x6001c;
const PIPESRC_B: usize = 0x6101c;
const PIPESRC_C: usize = 0x6201c;

const SRD_CTL: usize = 0x64800;
const SRD_STATUS: usize = 0x64840;
const SRD_CTL_ENABLE: u32 = 1 << 31;
const SRD_STATUS_STATE_MASK: u32 = 7 << 29;

const DDI_BUF_CTL_ENABLE: u32 = 1 << 31;

const DP_TP_CTL_TRANSPORT_ENABLE: u32 = 1 << 31;
const DP_TP_CTL_ENHANCED_FRAME_ENABLE: u32 = 1 << 18;
const DP_TP_CTL_LINK_TRAIN_MASK: u32 = 7 << 8;
const DP_TP_CTL_LINK_TRAIN_PAT1: u32 = 0 << 8;
const DP_TP_CTL_LINK_TRAIN_PAT2: u32 = 1 << 8;
const DP_TP_CTL_LINK_TRAIN_IDLE: u32 = 2 << 8;
const DP_TP_CTL_LINK_TRAIN_NORMAL: u32 = 3 << 8;
const DP_TP_CTL_LINK_TRAIN_PAT3: u32 = 4 << 8;
const DP_TP_STATUS_MIN_IDLES_SENT: u32 = 1 << 25;

const DDI_FUNC_CTL_ENABLE: u32 = 1 << 31;
const DDI_FUNC_CTL_DDI_SELECT_B: u32 = 1 << 28;
const DDI_FUNC_CTL_DDI_SELECT_C: u32 = 2 << 28;
const DDI_FUNC_CTL_DDI_SELECT_D: u32 = 3 << 28;
const DDI_FUNC_CTL_DDI_SELECT_E: u32 = 4 << 28;
const DDI_FUNC_CTL_MODE_DVI: u32 = 1 << 24;
const DDI_FUNC_CTL_MODE_DP_SST: u32 = 2 << 24;
const DDI_FUNC_CTL_MODE_FDI: u32 = 4 << 24;
const DDI_FUNC_CTL_BPC_8: u32 = 0 << 20;
const DDI_FUNC_CTL_VSYNC_HIGH: u32 = 1 << 17;
const DDI_FUNC_CTL_HSYNC_HIGH: u32 = 1 << 16;
const DDI_FUNC_CTL_EDP_SELECT_MASK: u32 = 7 << 12;
const DDI_FUNC_CTL_EDP_SELECT_ALWAYS_ON: u32 = 0 << 12;
const DDI_FUNC_CTL_EDP_SELECT_PIPE_A: u32 = 4 << 12;
const DDI_FUNC_CTL_EDP_SELECT_PIPE_B: u32 = 5 << 12;
const DDI_FUNC_CTL_EDP_SELECT_PIPE_C: u32 = 6 << 12;

const TRANS_DATA_M_TU_64: u32 = 63 << 25;
const TRANS_MSA_MISC_SYNC_CLK: u32 = 1 << 0;
const TRANS_MSA_MISC_8BPC: u32 = 1 << 5;
const TRANS_CONF_ENABLE: u32 = 1 << 31;
const TRANS_CONF_ENABLED_STATUS: u32 = 1 << 30;

const DSPCNTR_ENABLE: u32 = 1 << 31;
const DSPCNTR_FORMAT_BGRX8888: u32 = 6 << 26;

const PCH_RAWCLK_FREQ: usize = 0xc6204;

const LCPLL_CTL: usize = 0x130040;
const LCPLL_CTL_CD_FREQ_SEL_MASK: u32 = 3 << 26;
const LCPLL_CTL_CD_FREQ_SEL_HSW_ALT: u32 = 1 << 26;

const DEFAULT_HASWELL_HDMI_TRANSLATION: u8 = 6;
const DEFAULT_BROADWELL_HDMI_TRANSLATION: u8 = 7;
const PCODE_MAILBOX: usize = 0x138124;
const PCODE_DATA0: usize = 0x138128;
const PCODE_DATA1: usize = 0x13812c;
const PCODE_READY: u32 = 1 << 31;
const DISPLAY_IPS_CONTROL: u32 = 0x19;
const POLL_TIMEOUT_IPS_US: u64 = 42_000;
const BDW_SRD_REGS: [(usize, usize); 4] = [
    (0x6f800, 0x6f840), // Transcoder eDP
    (0x60800, 0x60840), // Transcoder A
    (0x61800, 0x61840), // Transcoder B
    (0x62800, 0x62840), // Transcoder C
];
const DEFAULT_BACKLIGHT_PWM_HZ: u32 = 200;
const DEFAULT_BACKLIGHT_DUTY_PERCENT: u8 = 100;

const RECEIVER_CAPS_LEN: usize = 15;
const LINK_STATUS_LEN: usize = 6;
const CLOCK_RECOVERY_MAX_TRIES: u8 = 32;
const CLOCK_RECOVERY_MAX_SAME_VS_TRIES: u8 = 5;
const CHANNEL_EQ_MAX_TRIES: u8 = 6;

const POLL_TIMEOUT_PSR_US: u64 = 40_000;
const POLL_TIMEOUT_PDW_US: u64 = 20_000;
const POLL_TIMEOUT_PIPE_OFF_US: u64 = 40_000;
const POLL_TIMEOUT_DDI_IDLE_US: u64 = 10_000;
const POLL_TIMEOUT_DP_IDLE_US: u64 = 10_000;
const POLL_TIMEOUT_PANEL_ON_US: u64 = 1_000_000;

struct HaswellAux<'a> {
    mmio: &'a Mmio,
    cdclk_hz: u64,
    rawclk_hz: u64,
}

impl HaswellAux<'_> {
    fn aux_read(&self, port: Port, address: u32, out: &mut [u8]) -> Result<(), GmaError> {
        haswell_native_aux_read(self.mmio, port, self.cdclk_hz, self.rawclk_hz, address, out)
    }

    fn aux_write(&self, port: Port, address: u32, data: &[u8]) -> Result<(), GmaError> {
        haswell_native_aux_write(
            self.mmio,
            port,
            self.cdclk_hz,
            self.rawclk_hz,
            address,
            data,
        )
    }
}

pub struct Haswell;

impl sealed::Sealed for Haswell {}

impl GenerationOps for Haswell {
    const GENERATION: Generation = Generation::Haswell;

    fn init_display(ctx: &mut crate::gma::GmaContext<'_>, mode: Mode) -> Result<(), GmaError> {
        let port = crate::gma::selected_enabled_port(ctx.config.outputs)?;
        let mmio = ctx.mmio();
        let cdclk_hz = detect_cdclk_hz(&mmio, ctx.config.cpu);
        let rawclk = rawclk_hz(ctx.config.cpu);
        let aux = HaswellAux {
            mmio: &mmio,
            cdclk_hz,
            rawclk_hz: rawclk,
        };
        init_output(
            &mmio,
            &aux,
            ctx.config.cpu,
            port,
            ctx.pipe,
            mode,
            ctx.surface,
            ctx.config.framebuffer.scaling,
            ctx.config.vbt,
        )
    }

    fn disable_output(
        mmio: &Mmio,
        cpu: Cpu,
        pipe: Pipe,
        port: Port,
        _state: &mut crate::gma::state::GenerationState,
    ) -> Result<(), GmaError> {
        disable_output_on(mmio, cpu, pipe, port)
    }

    fn clean(mmio: &Mmio, cpu: Cpu) {
        clean_state(mmio, cpu);
    }

    fn accepts_mode(_cpu: Cpu, port: Port, mode: &Mode) -> bool {
        port != Port::Vga || VgaPlan::new(*mode).is_some()
    }

    fn has_hotplug(port: Port) -> bool {
        port != Port::Vga
    }

    fn prepare_port_probe(mmio: &Mmio, cpu: Cpu, outputs: &[OutputConfig], vbt: Option<&[u8]>) {
        prepare_port_probe_on(mmio, cpu, outputs, vbt);
    }

    fn cleanup_unused_panel_probe(
        mmio: &Mmio,
        cpu: Cpu,
        outputs: &[OutputConfig],
        resolved_ports: &[Option<Port>],
    ) {
        cleanup_unused_panel_probe_on(mmio, cpu, outputs, resolved_ports);
    }
}

/// PCH raw clock frequency in Hz (`24 MHz` on Haswell-ULT/ULX, `125 MHz` on Traditional).
pub(crate) const fn rawclk_hz(cpu: Cpu) -> u64 {
    if cpu.is_haswell_lp() {
        24_000_000
    } else {
        125_000_000
    }
}

/// Decode Haswell or Broadwell CDCLK in Hz from `LCPLL_CTL` (`0x130040`) and CPU SKU.
///
/// Mirrors libgfxinit `HW.GFX.GMA.Power_And_Clocks.Get_Cur_CDClk`:
/// - On Haswell, `LCPLL_CTL[27:26] == 1` (`HSW_ALTERNATE`) selects 337.5 MHz
///   (ULX), 450 MHz (ULT), or 540 MHz (Trad); otherwise 450 MHz.
/// - On Broadwell, `LCPLL_CTL[27:26]` directly encodes 0 => 450 MHz,
///   1 => 540 MHz, 2 => 337.5 MHz, 3 => 675 MHz.
const fn decode_cdclk_hz(cpu: Cpu, lcpll_ctl: u32) -> u64 {
    let sel = (lcpll_ctl & LCPLL_CTL_CD_FREQ_SEL_MASK) >> 26;
    if cpu.is_broadwell() {
        match sel {
            0 => 450_000_000,
            1 => 540_000_000,
            2 => 337_500_000,
            _ => 675_000_000,
        }
    } else if (lcpll_ctl & LCPLL_CTL_CD_FREQ_SEL_MASK) == LCPLL_CTL_CD_FREQ_SEL_HSW_ALT {
        match cpu {
            Cpu::HaswellUlx => 337_500_000,
            Cpu::HaswellUlt => 450_000_000,
            _ => 540_000_000,
        }
    } else {
        450_000_000
    }
}

pub(crate) fn detect_cdclk_hz(mmio: &Mmio, cpu: Cpu) -> u64 {
    decode_cdclk_hz(cpu, mmio.read32(LCPLL_CTL))
}

/// Whether the Haswell/Broadwell Power Down Well (PDW) is required for `(cpu, port, pipe, scaled)`.
///
/// Matches libgfxinit `Need_PDW`: eDP on Pipe A runs purely in the Always-On
/// well unless scaling on Haswell (`Use_PDW_For_EDP_Scaling`); Broadwell scales
/// eDP on Pipe A without PDW.
const fn need_pdw(cpu: Cpu, port: Port, pipe: Pipe, scaled: bool) -> bool {
    !matches!(port, Port::Edp) || !matches!(pipe, Pipe::A) || (scaled && cpu.is_haswell())
}

/// Disable PSR (`SRD_CTL` on Haswell, per-transcoder `SRD_CTL_*` on Broadwell)
/// and IPS (`IPS_CTL` directly on Haswell-LP, PCODE `0x19` mailbox on Broadwell).
fn pre_all_off(mmio: &Mmio, cpu: Cpu) {
    if cpu.is_broadwell() {
        for (ctl, status) in BDW_SRD_REGS {
            if (mmio.read32(ctl) & SRD_CTL_ENABLE) != 0 {
                mmio.update32(ctl, SRD_CTL_ENABLE, 0);
                let _ = mmio.wait_mask(status, SRD_STATUS_STATE_MASK, 0, POLL_TIMEOUT_PSR_US);
            }
        }
    } else if (mmio.read32(SRD_CTL) & SRD_CTL_ENABLE) != 0 {
        mmio.update32(SRD_CTL, SRD_CTL_ENABLE, 0);
        let _ = mmio.wait_mask(SRD_STATUS, SRD_STATUS_STATE_MASK, 0, POLL_TIMEOUT_PSR_US);
    }
    let has_ips = cpu.is_broadwell() || cpu.is_haswell_lp();
    if has_ips && (mmio.read32(IPS_CTL) & IPS_CTL_ENABLE) != 0 {
        if cpu.is_broadwell() {
            if mmio.wait_mask(PCODE_MAILBOX, PCODE_READY, 0, POLL_TIMEOUT_IPS_US) {
                mmio.write32(PCODE_DATA0, 0);
                mmio.write32(PCODE_DATA1, 0);
                mmio.write32(PCODE_MAILBOX, PCODE_READY | DISPLAY_IPS_CONTROL);
                let _ = mmio.wait_mask(PCODE_MAILBOX, PCODE_READY, 0, POLL_TIMEOUT_IPS_US);
            }
            let _ = mmio.wait_mask(IPS_CTL, IPS_CTL_ENABLE, 0, POLL_TIMEOUT_IPS_US);
        } else {
            mmio.update32(IPS_CTL, IPS_CTL_ENABLE, 0);
        }
        delay_us(20_000);
    }
}

fn pdw_on(mmio: &Mmio) {
    let ctl1 = mmio.read32(PWR_WELL_CTL_BIOS);
    let ctl2 = mmio.read32(PWR_WELL_CTL_DRIVER);
    let ctl3 = mmio.read32(PWR_WELL_CTL_KVMR);
    let ctl4 = mmio.read32(PWR_WELL_CTL_DEBUG);

    if ((ctl1 | ctl2 | ctl3 | ctl4) & PWR_WELL_CTL_ENABLE_REQUEST) == 0 {
        let _ = mmio.wait_mask(
            PWR_WELL_CTL_DRIVER,
            PWR_WELL_CTL_STATE_ENABLED,
            0,
            POLL_TIMEOUT_PDW_US,
        );
    }
    if (ctl2 & PWR_WELL_CTL_ENABLE_REQUEST) == 0 {
        mmio.write32(PWR_WELL_CTL_DRIVER, PWR_WELL_CTL_ENABLE_REQUEST);
        let _ = mmio.wait_mask(
            PWR_WELL_CTL_DRIVER,
            PWR_WELL_CTL_STATE_ENABLED,
            PWR_WELL_CTL_STATE_ENABLED,
            POLL_TIMEOUT_PDW_US,
        );
    }
}

fn pdw_off(mmio: &Mmio) {
    let ctl1 = mmio.read32(PWR_WELL_CTL_BIOS);
    let ctl2 = mmio.read32(PWR_WELL_CTL_DRIVER);
    let ctl3 = mmio.read32(PWR_WELL_CTL_KVMR);
    let ctl4 = mmio.read32(PWR_WELL_CTL_DEBUG);

    if ((ctl1 | ctl2 | ctl3 | ctl4) & PWR_WELL_CTL_ENABLE_REQUEST) != 0 {
        let _ = mmio.wait_mask(
            PWR_WELL_CTL_DRIVER,
            PWR_WELL_CTL_STATE_ENABLED,
            PWR_WELL_CTL_STATE_ENABLED,
            POLL_TIMEOUT_PDW_US,
        );
    }
    if (ctl1 & PWR_WELL_CTL_ENABLE_REQUEST) != 0 {
        mmio.write32(PWR_WELL_CTL_BIOS, 0);
    }
    if (ctl2 & PWR_WELL_CTL_ENABLE_REQUEST) != 0 {
        mmio.write32(PWR_WELL_CTL_DRIVER, 0);
    }
}

fn apply_panel_op(mmio: &Mmio, op: PanelRegisterOp) {
    match op {
        PanelRegisterOp::Write { register, value } => mmio.write32(register, value),
        PanelRegisterOp::Update {
            register,
            mask_unset,
            mask_set,
        } => mmio.update32(register, mask_unset, mask_set),
        PanelRegisterOp::Set { register, mask } => mmio.update32(register, 0, mask),
        PanelRegisterOp::Clear { register, mask } => mmio.update32(register, mask, 0),
    }
}

fn setup_edp_panel_sequencer(mmio: &Mmio, cpu: Cpu) {
    let regs = PanelPowerRegs::PCH;
    let delays = PanelPowerDelays::from_registers(
        mmio.read32(regs.on_delays),
        mmio.read32(regs.off_delays),
        mmio.read32(regs.divisor),
    );
    let plan = panel_power_sequencer_plan(
        regs,
        delays,
        PanelPowerPortSelect::DpA,
        true,
        false, // Has_PP_Write_Protection = false on Haswell
    );
    apply_panel_op(mmio, plan.control);
    if plan.override_delays {
        apply_panel_op(mmio, plan.on_delays);
        apply_panel_op(mmio, plan.off_delays);
        apply_panel_op(mmio, plan.cycle_delay);
    }
    // Ensure PP_DIVISOR reference clock divider (bits 31:8 = rawclk / 20 kHz - 1)
    // is populated when reset left it zero.
    let divisor = mmio.read32(regs.divisor);
    if (divisor & 0xffff_ff00) == 0 {
        let ref_div = ((rawclk_hz(cpu) / 20_000) - 1) as u32;
        mmio.write32(regs.divisor, (ref_div << 8) | (divisor & 0x1f));
    }
}

fn panel_power_on(mmio: &Mmio) -> Result<(), GmaError> {
    let regs = PanelPowerRegs::PCH;
    let control = mmio.read32(regs.control);
    let was_on = (control & PP_CONTROL::TARGET_ON::SET.value) != 0;
    let next = control | PP_CONTROL::TARGET_ON::SET.value;
    mmio.write32(regs.control, next);
    mmio.posting_read(regs.control);
    if !was_on {
        delay_us(210_000);
    }
    let ready_mask = PP_STATUS::SEQUENCE.val(3).value | PP_STATUS::ON::SET.value;
    let ready_val = PP_STATUS::ON::SET.value;
    if mmio.wait_mask(regs.status, ready_mask, ready_val, POLL_TIMEOUT_PANEL_ON_US) {
        Ok(())
    } else {
        Err(GmaError::Timeout)
    }
}

fn panel_off(mmio: &Mmio) {
    let ctrl = panel_power_control_plan(PanelPowerRegs::PCH);
    apply_panel_op(mmio, ctrl.backlight_off);
    if (mmio.read32(BLC_PWM_PCH_CTL1) & BLM_PCH_PWM_ENABLE) != 0 {
        mmio.update32(BLC_PWM_PCH_CTL1, BLM_PCH_PWM_ENABLE, 0);
    }
    apply_panel_op(mmio, ctrl.panel_off);
    mmio.posting_read(PanelPowerRegs::PCH.control);
}

fn backlight_on(mmio: &Mmio, cpu: Cpu, vbt: Option<&[u8]>) {
    let (pwm_hz, active_low) = vbt
        .and_then(|bytes| Vbt::parse(bytes).ok())
        .and_then(|parsed| parsed.lfp_panel_metadata().ok())
        .and_then(|meta| meta.backlight)
        .filter(|bl| bl.pwm_freq_hz > 0)
        .map(|bl| (u32::from(bl.pwm_freq_hz), bl.active_low_pwm))
        .unwrap_or((DEFAULT_BACKLIGHT_PWM_HZ, false));

    if let Some(plan) = HaswellBacklightPwmPlan::new(
        cpu.is_haswell_lp(),
        pwm_hz,
        active_low,
        DEFAULT_BACKLIGHT_DUTY_PERCENT,
    ) {
        apply_panel_op(mmio, plan.south_chicken2);
        apply_panel_op(mmio, plan.pch_ctl2);
        apply_panel_op(mmio, plan.pch_ctl1);
    }
    let ctrl = panel_power_control_plan(PanelPowerRegs::PCH);
    apply_panel_op(mmio, ctrl.backlight_on);
    mmio.posting_read(PanelPowerRegs::PCH.control);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transcoder {
    A,
    B,
    C,
    Edp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TranscoderRegs {
    htotal: usize,
    hblank: usize,
    hsync: usize,
    vtotal: usize,
    vblank: usize,
    vsync: usize,
    data_m1: usize,
    data_n1: usize,
    link_m1: usize,
    link_n1: usize,
    ddi_func_ctl: usize,
    msa_misc: usize,
    conf: usize,
    clk_sel: Option<usize>,
}

impl Transcoder {
    const fn for_pipe(pipe: Pipe) -> Self {
        match pipe {
            Pipe::A => Self::A,
            Pipe::B => Self::B,
            Pipe::C => Self::C,
        }
    }

    const fn for_output(pipe: Pipe, ddi: DdiPort) -> Self {
        match ddi {
            DdiPort::A => Self::Edp,
            _ => Self::for_pipe(pipe),
        }
    }

    const fn regs(self) -> TranscoderRegs {
        let (timing_base, conf, clk_sel) = match self {
            Self::A => (0x60000, 0x70008, Some(TRANSA_CLK_SEL)),
            Self::B => (0x61000, 0x71008, Some(TRANSB_CLK_SEL)),
            Self::C => (0x62000, 0x72008, Some(TRANSC_CLK_SEL)),
            Self::Edp => (0x6f000, 0x7f008, None),
        };
        TranscoderRegs {
            htotal: timing_base,
            hblank: timing_base + 0x04,
            hsync: timing_base + 0x08,
            vtotal: timing_base + 0x0c,
            vblank: timing_base + 0x10,
            vsync: timing_base + 0x14,
            data_m1: timing_base + 0x30,
            data_n1: timing_base + 0x34,
            link_m1: timing_base + 0x40,
            link_n1: timing_base + 0x44,
            ddi_func_ctl: timing_base + 0x400,
            msa_misc: timing_base + 0x410,
            conf,
            clk_sel,
        }
    }
}

const fn pipe_base(pipe: Pipe) -> usize {
    match pipe {
        Pipe::A => 0x70000,
        Pipe::B => 0x71000,
        Pipe::C => 0x72000,
    }
}

const fn pipesrc_reg(pipe: Pipe) -> usize {
    match pipe {
        Pipe::A => PIPESRC_A,
        Pipe::B => PIPESRC_B,
        Pipe::C => PIPESRC_C,
    }
}

const fn wm_linetime_reg(pipe: Pipe) -> usize {
    match pipe {
        Pipe::A => WM_LINETIME_A,
        Pipe::B => WM_LINETIME_B,
        Pipe::C => WM_LINETIME_C,
    }
}

/// Compute Haswell `WM_LINETIME` (in units of 1/8 µs, masked to 9 bits).
const fn wm_linetime(mode: Mode) -> u32 {
    if mode.pixel_clock_khz == 0 {
        return 0;
    }
    let numerator = (mode.htotal as u64) * 8_000 + (mode.pixel_clock_khz as u64) / 2;
    ((numerator / mode.pixel_clock_khz as u64) as u32) & 0x1ff
}

const fn ddi_regs_offsets(ddi: DdiPort) -> (usize, usize, Option<usize>, usize) {
    let idx = match ddi {
        DdiPort::A => 0,
        DdiPort::B => 1,
        DdiPort::C => 2,
        DdiPort::D => 3,
        DdiPort::E => 4,
    };
    let buf_ctl = 0x64000 + idx * 0x100;
    let dp_tp_ctl = 0x64040 + idx * 0x100;
    let dp_tp_status = match ddi {
        DdiPort::A => None,
        _ => Some(0x64044 + idx * 0x100),
    };
    let port_clk_sel = HSW_PORT_CLK_SEL_BASE + idx * 4;
    (buf_ctl, dp_tp_ctl, dp_tp_status, port_clk_sel)
}

const fn trans_clk_sel_for_ddi(ddi: DdiPort) -> u32 {
    match ddi {
        DdiPort::B => TRANS_CLK_SEL_DDIB,
        DdiPort::C => TRANS_CLK_SEL_DDIC,
        DdiPort::D => TRANS_CLK_SEL_DDID,
        _ => TRANS_CLK_SEL_NONE,
    }
}

const fn edp_select_bits(cpu: Cpu, pipe: Pipe, scaled: bool) -> u32 {
    match pipe {
        Pipe::A if !(scaled && cpu.is_haswell()) => DDI_FUNC_CTL_EDP_SELECT_ALWAYS_ON,
        Pipe::A => DDI_FUNC_CTL_EDP_SELECT_PIPE_A,
        Pipe::B => DDI_FUNC_CTL_EDP_SELECT_PIPE_B,
        Pipe::C => DDI_FUNC_CTL_EDP_SELECT_PIPE_C,
    }
}

const fn port_clk_sel_for_dp_rate(rate: DpLinkRate) -> u32 {
    match rate {
        DpLinkRate::Hbr2 => PORT_CLK_SEL_LCPLL2700,
        DpLinkRate::Hbr => PORT_CLK_SEL_LCPLL1350,
        _ => PORT_CLK_SEL_LCPLL810,
    }
}

fn init_ddi_buf_trans(mmio: &Mmio, cpu: Cpu, ddi: DdiPort) -> Result<(), GmaError> {
    let hdmi_index = if cpu.is_broadwell() {
        DEFAULT_BROADWELL_HDMI_TRANSLATION
    } else {
        DEFAULT_HASWELL_HDMI_TRANSLATION
    };
    let table = hsw_ddi_buffer_translations(cpu, ddi, false, hdmi_index)?;
    let base = ddi.buf_trans_base();
    for (index, &word) in table.iter().enumerate() {
        mmio.write32(base + index * 4, word);
    }
    Ok(())
}

/// Disable one DDI port (`DDI_BUF_CTL`, `DP_TP_CTL`, idle wait, `PORT_CLK_SEL = NONE`).
///
/// Preserves bit 4 (`DDI_A_4_LANES`) and bit 0 (`INIT_DISPLAY_DETECTED`) in `DDI_BUF_CTL`.
fn digital_off(mmio: &Mmio, ddi: DdiPort) {
    let (buf_ctl_reg, dp_tp_ctl_reg, _, port_clk_sel_reg) = ddi_regs_offsets(ddi);
    let was_enabled = (mmio.read32(buf_ctl_reg) & DDI_BUF_CTL_ENABLE) != 0;
    if was_enabled {
        mmio.update32(buf_ctl_reg, DDI_BUF_CTL_ENABLE, 0);
    }
    mmio.update32(dp_tp_ctl_reg, DP_TP_CTL_TRANSPORT_ENABLE, 0);
    if was_enabled {
        let _ = mmio.wait_mask(
            buf_ctl_reg,
            DDI_BUF_CTL_IDLE_STATUS,
            DDI_BUF_CTL_IDLE_STATUS,
            POLL_TIMEOUT_DDI_IDLE_US,
        );
    }
    mmio.write32(port_clk_sel_reg, PORT_CLK_SEL_NONE);
}

fn disable_transcoder(mmio: &Mmio, cpu: Cpu, trans: Transcoder) {
    let regs = trans.regs();
    let enabled = (mmio.read32(regs.conf) & TRANS_CONF_ENABLE) != 0;
    if enabled {
        mmio.update32(regs.conf, TRANS_CONF_ENABLE, 0);
    }
    // Broadwell workaround: TRANS_CONF_ENABLED_STATUS may read stuck if the
    // pipe was never enabled since reset.
    if !cpu.is_broadwell() || enabled {
        let _ = mmio.wait_mask(
            regs.conf,
            TRANS_CONF_ENABLED_STATUS,
            0,
            POLL_TIMEOUT_PIPE_OFF_US,
        );
    }
    if (mmio.read32(regs.ddi_func_ctl) & DDI_FUNC_CTL_ENABLE) != 0 {
        mmio.write32(regs.ddi_func_ctl, 0);
    }
}

fn disable_pipe_transcoders(mmio: &Mmio, cpu: Cpu, pipe: Pipe) {
    let edp_func = mmio.read32(Transcoder::Edp.regs().ddi_func_ctl) & DDI_FUNC_CTL_EDP_SELECT_MASK;
    let edp_bound_to_pipe = match pipe {
        Pipe::A => {
            edp_func == DDI_FUNC_CTL_EDP_SELECT_ALWAYS_ON
                || edp_func == DDI_FUNC_CTL_EDP_SELECT_PIPE_A
        }
        Pipe::B => edp_func == DDI_FUNC_CTL_EDP_SELECT_PIPE_B,
        Pipe::C => edp_func == DDI_FUNC_CTL_EDP_SELECT_PIPE_C,
    };
    if edp_bound_to_pipe {
        disable_transcoder(mmio, cpu, Transcoder::Edp);
    }
    disable_transcoder(mmio, cpu, Transcoder::for_pipe(pipe));
    if let Some(clk_sel) = Transcoder::for_pipe(pipe).regs().clk_sel {
        mmio.write32(clk_sel, TRANS_CLK_SEL_NONE);
    }
}

fn disable_pipe_planes_and_pfit(mmio: &Mmio, pipe: Pipe) {
    let base = pipe_base(pipe);
    mmio.write32(base + 0x80, 0); // CUR_CTL
    mmio.write32(base + 0xa0, 0); // CUR_FBC_CTL
    if (mmio.read32(base + 0x180) & DSPCNTR_ENABLE) != 0 {
        mmio.update32(base + 0x180, DSPCNTR_ENABLE, 0);
        mmio.write32(base + 0x19c, 0); // DSPSURF arm
    }
    let pfit = IronlakePfitRegs::for_pipe(pipe);
    mmio.update32(pfit.control, 1 << 31, 0);
    mmio.write32(pfit.win_size, 0);
}

const fn haswell_max_voltage_swing() -> VoltageSwing {
    VoltageSwing::Level2
}

const fn haswell_max_pre_emphasis(vs: VoltageSwing) -> PreEmphasis {
    match vs {
        VoltageSwing::Level0 => PreEmphasis::Level3,
        VoltageSwing::Level1 => PreEmphasis::Level2,
        VoltageSwing::Level2 => PreEmphasis::Level1,
        VoltageSwing::Level3 => PreEmphasis::Level0,
    }
}

const fn clamp_haswell_train_set(set: TrainSet) -> TrainSet {
    let vs = if (set.voltage_swing as u8) > (haswell_max_voltage_swing() as u8) {
        haswell_max_voltage_swing()
    } else {
        set.voltage_swing
    };
    let max_pe = haswell_max_pre_emphasis(vs);
    let pe = if (set.pre_emphasis as u8) > (max_pe as u8) {
        max_pe
    } else {
        set.pre_emphasis
    };
    TrainSet {
        voltage_swing: vs,
        pre_emphasis: pe,
    }
}

/// Map `(VoltageSwing, PreEmphasis)` to Haswell `DDI_BUF_CTL` `TRANS_SELECT` index (0..=8).
const fn haswell_trans_select(train_set: TrainSet) -> u8 {
    match (train_set.voltage_swing, train_set.pre_emphasis) {
        (VoltageSwing::Level0, PreEmphasis::Level0) => 0,
        (VoltageSwing::Level0, PreEmphasis::Level1) => 1,
        (VoltageSwing::Level0, PreEmphasis::Level2) => 2,
        (VoltageSwing::Level0, PreEmphasis::Level3) => 3,
        (VoltageSwing::Level1, PreEmphasis::Level0) => 4,
        (VoltageSwing::Level1, PreEmphasis::Level1) => 5,
        (VoltageSwing::Level1, PreEmphasis::Level2) => 6,
        (VoltageSwing::Level2, PreEmphasis::Level0) => 7,
        (VoltageSwing::Level2, PreEmphasis::Level1) => 8,
        (VoltageSwing::Level3, PreEmphasis::Level0) => 9,
        _ => 0,
    }
}

const fn haswell_dp_tp_pattern(pattern: TrainingPattern) -> u32 {
    match pattern {
        TrainingPattern::Pattern1 => DP_TP_CTL_LINK_TRAIN_PAT1,
        TrainingPattern::Pattern2 => DP_TP_CTL_LINK_TRAIN_PAT2,
        TrainingPattern::Pattern3 => DP_TP_CTL_LINK_TRAIN_PAT3,
        TrainingPattern::None => DP_TP_CTL_LINK_TRAIN_NORMAL,
    }
}

fn write_dp_tp_ctl(mmio: &Mmio, ddi: DdiPort, link: DpLinkConfig, pattern_bits: u32) {
    let (_, dp_tp_ctl_reg, _, _) = ddi_regs_offsets(ddi);
    let enhanced = if link.enhanced_framing {
        DP_TP_CTL_ENHANCED_FRAME_ENABLE
    } else {
        0
    };
    mmio.write32(
        dp_tp_ctl_reg,
        DP_TP_CTL_TRANSPORT_ENABLE | enhanced | pattern_bits,
    );
}

fn set_ddi_signal_levels(
    mmio: &Mmio,
    ddi: DdiPort,
    link: DpLinkConfig,
    train_set: TrainSet,
) -> Result<(), GmaError> {
    let (buf_ctl_reg, _, _, _) = ddi_regs_offsets(ddi);
    let lanes = DdiLaneCount::new(link.lane_count)?;
    let current = mmio.read32(buf_ctl_reg);
    let was_enabled = (current & DDI_BUF_CTL_ENABLE) != 0;
    let next = ddi_buf_ctl_dp_rmw(current, haswell_trans_select(train_set), lanes, true);
    mmio.write32(buf_ctl_reg, next);
    mmio.posting_read(buf_ctl_reg);
    if !was_enabled {
        // Intel Haswell PRM / libgfxinit: wait >= 518 us after first DDI buffer enable.
        delay_us(600);
    }
    Ok(())
}

fn haswell_sink_training_payload(
    pattern: TrainingPattern,
    train_set: TrainSet,
    lane_count: u8,
    out: &mut [u8; 5],
) -> Result<usize, GmaError> {
    if !matches!(lane_count, 1 | 2 | 4) {
        return Err(GmaError::InvalidConfig);
    }
    let clamped = clamp_haswell_train_set(train_set);
    out[0] = pattern.encode();
    let lane_byte = clamped.encode(
        haswell_max_voltage_swing(),
        haswell_max_pre_emphasis(clamped.voltage_swing),
    );
    for slot in out.iter_mut().skip(1).take(lane_count as usize) {
        *slot = lane_byte;
    }
    Ok(1 + lane_count as usize)
}

fn haswell_adjusted_train_set(status: LinkStatus, lane_count: u8) -> TrainSet {
    let mut vs = VoltageSwing::Level0;
    let mut pe = PreEmphasis::Level0;
    for lane in 0..lane_count {
        let req = status.requested_train_set(lane);
        if (req.voltage_swing as u8) > (vs as u8) {
            vs = req.voltage_swing;
        }
        if (req.pre_emphasis as u8) > (pe as u8) {
            pe = req.pre_emphasis;
        }
    }
    clamp_haswell_train_set(TrainSet {
        voltage_swing: vs,
        pre_emphasis: pe,
    })
}

const fn cr_delay_us(link: DpLinkConfig) -> u32 {
    if matches!(link.link_rate, DpLinkRate::Hbr2) && link.aux_rd_interval != 0 {
        (link.aux_rd_interval as u32) * 4_000
    } else {
        100
    }
}

const fn eq_delay_us(link: DpLinkConfig) -> u32 {
    if link.aux_rd_interval != 0 {
        (link.aux_rd_interval as u32) * 4_000
    } else {
        400
    }
}

fn train_haswell_dp_once(
    mmio: &Mmio,
    aux: &HaswellAux<'_>,
    port: Port,
    ddi: DdiPort,
    link: DpLinkConfig,
) -> Result<(), GmaError> {
    let writes = sink_link_config_writes(link);
    aux.aux_write(
        port,
        DPCD_LINK_BW_SET,
        &[writes.link_bw_set, writes.lane_count_set],
    )?;
    aux.aux_write(
        port,
        DPCD_DOWNSPREAD_CTRL,
        &[writes.downspread_ctrl, writes.main_link_channel_coding],
    )?;

    let mut train_set = TrainSet {
        voltage_swing: VoltageSwing::Level0,
        pre_emphasis: PreEmphasis::Level0,
    };
    let mut same_vs_tries = 0u8;
    let mut last_vs = train_set.voltage_swing;
    let mut cr_ok = false;

    for _ in 0..CLOCK_RECOVERY_MAX_TRIES {
        write_dp_tp_ctl(mmio, ddi, link, DP_TP_CTL_LINK_TRAIN_PAT1);
        set_ddi_signal_levels(mmio, ddi, link, train_set)?;
        let mut payload = [0u8; 5];
        let len = haswell_sink_training_payload(
            TrainingPattern::Pattern1,
            train_set,
            link.lane_count,
            &mut payload,
        )?;
        aux.aux_write(port, DPCD_TRAINING_PATTERN_SET, &payload[..len])?;

        delay_us(cr_delay_us(link));
        let mut status_bytes = [0u8; LINK_STATUS_LEN];
        aux.aux_read(port, DPCD_LINK_STATUS, &mut status_bytes)?;
        let status = LinkStatus::parse(&status_bytes)?;
        if status.clock_recovery_done(link.lane_count) {
            cr_ok = true;
            break;
        }
        let next = haswell_adjusted_train_set(status, link.lane_count);
        if next.voltage_swing == last_vs {
            same_vs_tries += 1;
        } else {
            same_vs_tries = 0;
            last_vs = next.voltage_swing;
        }
        if same_vs_tries >= CLOCK_RECOVERY_MAX_SAME_VS_TRIES
            || train_set.voltage_swing == haswell_max_voltage_swing()
        {
            break;
        }
        train_set = next;
    }
    if !cr_ok {
        return Err(GmaError::HardwareError);
    }

    let eq_pattern = if link.tps3_supported {
        TrainingPattern::Pattern3
    } else {
        TrainingPattern::Pattern2
    };
    let mut eq_ok = false;
    for _ in 0..CHANNEL_EQ_MAX_TRIES {
        write_dp_tp_ctl(mmio, ddi, link, haswell_dp_tp_pattern(eq_pattern));
        set_ddi_signal_levels(mmio, ddi, link, train_set)?;
        let mut payload = [0u8; 5];
        let len =
            haswell_sink_training_payload(eq_pattern, train_set, link.lane_count, &mut payload)?;
        aux.aux_write(port, DPCD_TRAINING_PATTERN_SET, &payload[..len])?;

        delay_us(eq_delay_us(link));
        let mut status_bytes = [0u8; LINK_STATUS_LEN];
        aux.aux_read(port, DPCD_LINK_STATUS, &mut status_bytes)?;
        let status = LinkStatus::parse(&status_bytes)?;
        if status.channel_eq_done(link.lane_count) {
            eq_ok = true;
            break;
        }
        if !status.clock_recovery_done(link.lane_count) {
            break;
        }
        train_set = haswell_adjusted_train_set(status, link.lane_count);
    }
    if !eq_ok {
        return Err(GmaError::HardwareError);
    }

    let mut end_payload = [0u8; 5];
    let end_len = haswell_sink_training_payload(
        TrainingPattern::None,
        TrainSet {
            voltage_swing: VoltageSwing::Level0,
            pre_emphasis: PreEmphasis::Level0,
        },
        link.lane_count,
        &mut end_payload,
    )?;
    aux.aux_write(port, DPCD_TRAINING_PATTERN_SET, &end_payload[..end_len])?;

    write_dp_tp_ctl(mmio, ddi, link, DP_TP_CTL_LINK_TRAIN_IDLE);
    // Haswell `End_EDP_Training_Late`: DDI-A stays in IDLE until Post_On (after
    // PIPE_EDP_CONF enable). Non-eDP ports wait for MIN_IDLES_SENT and enter NORMAL now.
    if ddi != DdiPort::A {
        let (_, _, dp_tp_status, _) = ddi_regs_offsets(ddi);
        if let Some(status_reg) = dp_tp_status {
            let _ = mmio.wait_mask(
                status_reg,
                DP_TP_STATUS_MIN_IDLES_SENT,
                DP_TP_STATUS_MIN_IDLES_SENT,
                POLL_TIMEOUT_DP_IDLE_US,
            );
        }
        write_dp_tp_ctl(mmio, ddi, link, DP_TP_CTL_LINK_TRAIN_NORMAL);
    }
    Ok(())
}

fn train_haswell_dp(
    mmio: &Mmio,
    aux: &HaswellAux<'_>,
    cpu: Cpu,
    port: Port,
    ddi: DdiPort,
    mode: Mode,
) -> Result<DpLinkConfig, GmaError> {
    let mut caps_bytes = [0u8; RECEIVER_CAPS_LEN];
    aux.aux_read(port, DPCD_RECEIVER_CAPS, &mut caps_bytes)?;
    let mut caps = ReceiverCaps::parse(&caps_bytes)?;
    // libgfxinit `DP_Max_2_7_GHz := CPU_Haswell and Is_ULX`: ULX LCPLL has no 2.7 GHz (5.4 Gbps) tap.
    if cpu == Cpu::HaswellUlx && matches!(caps.max_link_rate, DpLinkRate::Hbr2) {
        caps.max_link_rate = DpLinkRate::Hbr;
    }
    // Haswell DDI supports Training Pattern 3 (`TPS3_Supported => True`).
    let candidates = link_config_candidates(caps, mode, true)?;
    let (_, _, _, port_clk_sel_reg) = ddi_regs_offsets(ddi);
    let mut last_error = GmaError::ModeUnavailable;
    let mut index = 0usize;
    while let Some(link) = candidates.get(index) {
        for _attempt in 0..2 {
            mmio.write32(port_clk_sel_reg, port_clk_sel_for_dp_rate(link.link_rate));
            match train_haswell_dp_once(mmio, aux, port, ddi, link) {
                Ok(()) => return Ok(link),
                Err(err) => {
                    last_error = err;
                    let _ = aux.aux_write(port, DPCD_TRAINING_PATTERN_SET, &[0]);
                    digital_off(mmio, ddi);
                }
            }
        }
        index += 1;
    }
    Err(last_error)
}

fn clean_state(mmio: &Mmio, cpu: Cpu) {
    let vga = port_detect::haswell_vga(cpu, mmio);
    pre_all_off(mmio, cpu);
    panel_off(mmio);
    mmio.write32(CPU_VGACNTRL, VGA_DISPLAY_DISABLE);

    for pipe in [Pipe::A, Pipe::B, Pipe::C] {
        disable_pipe_planes_and_pfit(mmio, pipe);
        disable_pipe_transcoders(mmio, cpu, pipe);
    }

    let ddis: &[DdiPort] = if cpu.is_haswell_lp() {
        &[DdiPort::A, DdiPort::B, DdiPort::C]
    } else {
        &[DdiPort::A, DdiPort::B, DdiPort::C, DdiPort::D]
    };
    for &ddi in ddis {
        digital_off(mmio, ddi);
    }
    if vga {
        vga_off(mmio);
    }

    mmio.update32(WRPLL_CTL_1, WRPLL_CTL_ENABLE, 0);
    mmio.update32(WRPLL_CTL_2, WRPLL_CTL_ENABLE, 0);
    mmio.update32(SPLL_CTL, SPLL_CTL_ENABLE, 0);

    pdw_off(mmio);

    mmio.write32(PCH_RAWCLK_FREQ, (rawclk_hz(cpu) / 1_000_000) as u32);
    mmio.update32(NDE_RSTWRN_OPT, 0, RST_PCH_HANDSHAKE_EN);

    for &ddi in ddis {
        let _ = init_ddi_buf_trans(mmio, cpu, ddi);
    }
}

fn prepare_port_probe_on(mmio: &Mmio, cpu: Cpu, outputs: &[OutputConfig], _vbt: Option<&[u8]>) {
    if !cpu.is_haswell_family() {
        return;
    }
    let wants_non_edp = outputs
        .iter()
        .any(|output| output.enabled && output.port != Port::Edp);
    if wants_non_edp {
        pdw_on(mmio);
    }
    let wants_edp = outputs
        .iter()
        .any(|output| output.enabled && output.port == Port::Edp);
    if wants_edp {
        setup_edp_panel_sequencer(mmio, cpu);
        let _ = panel_power_on(mmio);
    }
}

fn cleanup_unused_panel_probe_on(
    mmio: &Mmio,
    cpu: Cpu,
    outputs: &[OutputConfig],
    resolved_ports: &[Option<Port>],
) {
    if !cpu.is_haswell_family() {
        return;
    }
    let wants_edp = outputs
        .iter()
        .any(|output| output.enabled && output.port == Port::Edp);
    let resolved_edp = resolved_ports.contains(&Some(Port::Edp));
    if wants_edp && !resolved_edp {
        panel_off(mmio);
    }
    let any_resolved = resolved_ports.iter().any(Option::is_some);
    if !any_resolved {
        pdw_off(mmio);
    }
}

fn allocate_wrpll(mmio: &Mmio, pipe: Pipe) -> (usize, u32) {
    let wrpll1_in_use = (mmio.read32(WRPLL_CTL_1) & WRPLL_CTL_ENABLE) != 0;
    let wrpll2_in_use = (mmio.read32(WRPLL_CTL_2) & WRPLL_CTL_ENABLE) != 0;
    match (wrpll1_in_use, wrpll2_in_use) {
        (false, _) => (WRPLL_CTL_1, PORT_CLK_SEL_WRPLL1),
        (true, false) => (WRPLL_CTL_2, PORT_CLK_SEL_WRPLL2),
        (true, true) => match pipe {
            Pipe::B => (WRPLL_CTL_2, PORT_CLK_SEL_WRPLL2),
            _ => (WRPLL_CTL_1, PORT_CLK_SEL_WRPLL1),
        },
    }
}

/// FDI: 2.7 Gbit/s (270 MHz symbols, 8 bits each) per lane, at most two
/// lanes into Lynx Point, which takes 8 bpc only.
const FDI_SYMBOL_KHZ: u64 = 270_000;
const FDI_MAX_LANES: u8 = 2;

/// Voltage swing / pre-emphasis entries of the FDI `DDI_BUF_TRANS` table;
/// training tries each twice.
const FDI_BUF_TRANS_ENTRIES: u8 = 9;

/// The Lynx Point DAC's dot clock range in kHz (Linux `intel_crt_mode_valid`).
const VGA_DOTCLOCK_KHZ: core::ops::RangeInclusive<u32> = 25_000..=180_000;

/// A mode VGA can show, with the pixel clock and FDI link that carry it.
#[derive(Clone, Copy)]
struct VgaPlan {
    /// The mode at the clock iCLKIP makes, which both ends run at.
    mode: Mode,
    clock: lpt::IclkIp,
    link: DpLinkConfig,
}

impl VgaPlan {
    /// `None` outside the DAC's clock range, FDI's two lanes and 4096-pixel
    /// line, or for interlaced modes, which neither transcoder is set up for.
    ///
    /// The link takes the fewest lanes at 24 bpp, with 5% headroom for the
    /// spread of its CLKOUT_DP reference (Linux `ilk_get_lanes_required`;
    /// libgfxinit leaves none). That allows about 171 MHz.
    fn new(mut mode: Mode) -> Option<Self> {
        if !VGA_DOTCLOCK_KHZ.contains(&mode.pixel_clock_khz)
            || mode.hdisplay > 4096
            || mode.flags.contains(ModeFlags::INTERLACE)
        {
            return None;
        }
        let clock = lpt::IclkIp::for_clock(mode.pixel_clock_khz)?;
        mode.pixel_clock_khz = clock.clock_khz();
        let bandwidth = u64::from(mode.pixel_clock_khz) * 24 * 21 / 20;
        let lane_count = u8::try_from(bandwidth.div_ceil(FDI_SYMBOL_KHZ * 8))
            .ok()
            .filter(|lanes| (1..=FDI_MAX_LANES).contains(lanes))?;
        Some(Self {
            mode,
            clock,
            link: DpLinkConfig {
                link_rate: DpLinkRate::Hbr,
                lane_count,
                enhanced_framing: true,
                tps3_supported: false,
                aux_rd_interval: 0,
            },
        })
    }
}

const fn ddi_func_sync_bits(mode: Mode) -> u32 {
    (if mode.flags.contains(ModeFlags::PVSYNC) {
        DDI_FUNC_CTL_VSYNC_HIGH
    } else {
        0
    }) | (if mode.flags.contains(ModeFlags::PHSYNC) {
        DDI_FUNC_CTL_HSYNC_HIGH
    } else {
        0
    })
}

/// Train FDI from DDI E with the PCH receiver's auto-training, clocked by
/// SPLL from CLKOUT_DP. Each buffer translation is tried twice.
fn train_fdi(mmio: &Mmio, cpu: Cpu, plan: &VgaPlan) -> Result<(), GmaError> {
    let lanes = DdiLaneCount::new(plan.link.lane_count)?;
    init_ddi_buf_trans(mmio, cpu, DdiPort::E)?;
    lpt::rx_pre_train(mmio, plan.link.lane_count);

    mmio.write32(
        SPLL_CTL,
        (SPLL_CTL_FIELDS::ENABLE::SET
            + SPLL_CTL_FIELDS::REFERENCE::PchSsc
            + SPLL_CTL_FIELDS::FREQUENCY::Mhz1350)
            .value,
    );
    mmio.posting_read(SPLL_CTL);
    delay_us(20);
    let (buf_ctl, tp_ctl, tp_status, clk_sel) = ddi_regs_offsets(DdiPort::E);
    let tp_status = tp_status.ok_or(GmaError::UnsupportedPort)?;
    mmio.write32(clk_sel, PORT_CLK_SEL_SPLL);

    let fdi_tp = (DP_TP_CTL_REG::TRANSPORT_ENABLE::SET
        + DP_TP_CTL_REG::ENHANCED_FRAME_ENABLE::SET
        + DP_TP_CTL_REG::FDI_AUTOTRAIN::SET)
        .value;
    for trans_select in (0..FDI_BUF_TRANS_ENTRIES).flat_map(|entry| [entry; 2]) {
        mmio.write32(tp_ctl, fdi_tp | DP_TP_CTL_LINK_TRAIN_PAT1);
        let current = mmio.read32(buf_ctl);
        mmio.write32(
            buf_ctl,
            ddi_buf_ctl_dp_rmw(current, trans_select, lanes, true),
        );
        mmio.posting_read(buf_ctl);
        delay_us(600);
        lpt::rx_auto_train(mmio);
        if mmio.read32(tp_status) & DP_TP_STATUS_REG::FDI_AUTOTRAIN_DONE::SET.value != 0 {
            mmio.write32(tp_ctl, fdi_tp | DP_TP_CTL_LINK_TRAIN_NORMAL);
            return Ok(());
        }
        // Linux `hsw_fdi_link_train`: receiver, buffer, transport, then
        // the lanes once DDI E is idle.
        lpt::rx_disable(mmio);
        mmio.update32(buf_ctl, DDI_BUF_CTL_ENABLE, 0);
        mmio.posting_read(buf_ctl);
        mmio.update32(
            tp_ctl,
            DP_TP_CTL_TRANSPORT_ENABLE | DP_TP_CTL_LINK_TRAIN_MASK,
            DP_TP_CTL_LINK_TRAIN_PAT1,
        );
        mmio.posting_read(tp_ctl);
        let _ = mmio.wait_mask(
            buf_ctl,
            DDI_BUF_CTL_IDLE_STATUS,
            DDI_BUF_CTL_IDLE_STATUS,
            POLL_TIMEOUT_DDI_IDLE_US,
        );
        lpt::rx_lanes_off(mmio);
    }
    fstart_log::warn!("intel-gma: FDI training failed");
    mmio.write32(clk_sel, PORT_CLK_SEL_NONE);
    mmio.update32(SPLL_CTL, SPLL_CTL_ENABLE, 0);
    lpt::rx_clock_off(mmio);
    Err(GmaError::HardwareError)
}

/// VGA off after the CPU transcoder: DAC, PCH transcoder and pixel clock,
/// then FDI in Linux `hsw_fdi_disable` order, then SPLL.
fn vga_off(mmio: &Mmio) {
    lpt::dac_off(mmio);
    lpt::transcoder_off(mmio);
    if lpt::disable_iclkip(mmio).is_err() {
        fstart_log::warn!("intel-gma: iCLKIP did not answer on the sideband");
    }
    lpt::rx_disable(mmio);
    digital_off(mmio, DdiPort::E);
    lpt::rx_lanes_off(mmio);
    lpt::rx_clock_off(mmio);
    mmio.update32(SPLL_CTL, SPLL_CTL_ENABLE, 0);
}

/// VGA modeset: FDI from DDI E, the pipe's transcoder in FDI mode, then iCLKIP,
/// PCH transcoder A and the DAC (Linux `hsw_pre_enable_crt` and
/// `hsw_enable_crt`, libgfxinit `Connectors.DDI` with `Display = VGA`).
fn init_vga(
    mmio: &Mmio,
    cpu: Cpu,
    pipe: Pipe,
    mode: Mode,
    surface: SurfaceConfig,
    scaling: ScalingPolicy,
) -> Result<(), GmaError> {
    if !port_detect::haswell_vga(cpu, mmio) {
        return Err(GmaError::UnsupportedPort);
    }
    let plan = VgaPlan::new(mode).ok_or(GmaError::ModeUnavailable)?;
    let VgaPlan { mode, clock, link } = plan;
    pdw_on(mmio);

    // SPLL's spread reference (Linux `lpt_init_pch_refclk` with FDI).
    lpt::enable_clkout_dp_for_fdi(mmio)?;
    train_fdi(mmio, cpu, &plan)?;

    prepare_pipe(mmio, pipe, mode);
    let tregs = Transcoder::for_pipe(pipe).regs();
    if let Some(clk_sel) = tregs.clk_sel {
        mmio.write32(clk_sel, TRANS_CLK_SEL_DDIE);
    }
    let mn = link.m_n(mode, 8);
    mmio.write32(tregs.data_m1, TRANS_DATA_M_TU_64 | mn.data_m);
    mmio.write32(tregs.data_n1, mn.data_n);
    mmio.write32(tregs.link_m1, mn.link_m);
    mmio.write32(tregs.link_n1, mn.link_n);
    program_pipe(mmio, cpu, pipe, tregs, mode, surface, scaling)?;

    let ddi_func = DDI_FUNC_CTL_DDI_SELECT_E
        | DDI_FUNC_CTL_MODE_FDI
        | DDI_FUNC_CTL_BPC_8
        | ddi_func_sync_bits(mode)
        | (u32::from(link.lane_count - 1) << 1);
    mmio.write32(tregs.ddi_func_ctl, ddi_func);
    mmio.write32(tregs.ddi_func_ctl, ddi_func | DDI_FUNC_CTL_ENABLE);
    mmio.write32(tregs.conf, TRANS_CONF_ENABLE);
    mmio.posting_read(tregs.conf);

    lpt::program_iclkip(mmio, clock)?;
    lpt::transcoder_on(mmio, tregs.htotal)?;
    lpt::dac_on(mmio, mode);
    Ok(())
}

/// Pipe setup before its transcoder: legacy VGA plane, cursor and watermark
/// line time off or programmed.
fn prepare_pipe(mmio: &Mmio, pipe: Pipe, mode: Mode) {
    mmio.write32(CPU_VGACNTRL, VGA_DISPLAY_DISABLE);
    let base = pipe_base(pipe);
    mmio.write32(base + 0x80, 0); // CUR_CTL
    mmio.write32(base + 0xa0, 0); // CUR_FBC_CTL
    mmio.write32(wm_linetime_reg(pipe), wm_linetime(mode));
}

/// Transcoder timings, pipe source, panel fitter and primary plane.
fn program_pipe(
    mmio: &Mmio,
    cpu: Cpu,
    pipe: Pipe,
    tregs: TranscoderRegs,
    mode: Mode,
    surface: SurfaceConfig,
    scaling: ScalingPolicy,
) -> Result<(), GmaError> {
    let base = pipe_base(pipe);
    let pipe_cfg = PipeConfig::new(pipe, mode);
    mmio.write32(tregs.htotal, pipe_cfg.htotal());
    mmio.write32(tregs.hblank, pipe_cfg.hblank());
    mmio.write32(tregs.hsync, pipe_cfg.hsync());
    mmio.write32(tregs.vtotal, pipe_cfg.vtotal());
    mmio.write32(tregs.vblank, pipe_cfg.vblank());
    mmio.write32(tregs.vsync, pipe_cfg.vsync());
    mmio.write32(pipesrc_reg(pipe), PipeConfig::surface_source(surface)?);

    let pfit = IronlakePfitRegs::for_pipe(pipe);
    if scaler::requires_scaling(surface, mode) {
        let enc = scaler::encode_ironlake_pfit(
            pipe,
            surface.width,
            surface.height,
            mode.hdisplay,
            mode.vdisplay,
            scaling,
            true,
        )?;
        mmio.write32(pfit.control, enc.control);
        mmio.write32(pfit.win_pos, enc.win_pos);
        mmio.write32(pfit.win_size, enc.win_size);
    } else {
        mmio.update32(pfit.control, 1 << 31, 0);
        mmio.write32(pfit.win_size, 0);
    }

    let plane = PlaneConfig::new(
        primary_for_pipe(pipe),
        pipe,
        PlaneAddressModel::Surface,
        surface,
    );
    let plane_fmt = DSPCNTR_FORMAT_BGRX8888 | plane.legacy_tiling_bits();
    mmio.write32(base + 0x180, plane_fmt); // DSPCNTR (disabled while configuring)
    mmio.write32(base + 0x188, plane.stride_bytes()?); // DSPSTRIDE
    mmio.write32(base + 0x184, 0); // DSPLINOFF
    mmio.write32(base + 0x1a4, plane.tile_offset()); // DSPTILEOFF
    mmio.write32(base + 0x19c, surface.plane_surface_offset()); // DSPSURF
    mmio.write32(base + 0x180, DSPCNTR_ENABLE | plane_fmt);
    mmio.write32(base + 0x19c, surface.plane_surface_offset());

    if cpu.is_broadwell() {
        // Broadwell moved pipe BPC/dither config from PIPECONF to PIPE_MISC
        // (offset +0x30 from pipe base); 0 selects 8 bpc with dithering off.
        mmio.write32(base + 0x30, 0);
    }

    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "one output's port, pipe, mode and plane"
)]
fn init_output(
    mmio: &Mmio,
    aux: &HaswellAux<'_>,
    cpu: Cpu,
    port: Port,
    pipe: Pipe,
    mode: Mode,
    surface: SurfaceConfig,
    scaling: ScalingPolicy,
    vbt: Option<&[u8]>,
) -> Result<(), GmaError> {
    if !cpu.is_haswell_family() {
        return Err(GmaError::UnsupportedPlatform);
    }
    if port == Port::Vga {
        return init_vga(mmio, cpu, pipe, mode, surface, scaling);
    }
    let ddi = DdiPort::from_port(port)?;
    if cpu.is_haswell_lp() && ddi == DdiPort::D {
        return Err(GmaError::UnsupportedPort);
    }
    let cdclk_hz = detect_cdclk_hz(mmio, cpu);
    if u64::from(mode.pixel_clock_khz) * 1_000 > cdclk_hz {
        return Err(GmaError::ModeUnavailable);
    }

    let scaled = scaler::requires_scaling(surface, mode);
    if need_pdw(cpu, port, pipe, scaled) {
        pdw_on(mmio);
    }

    init_ddi_buf_trans(mmio, cpu, ddi)?;

    let is_dp = matches!(
        port,
        Port::Edp | Port::DpA | Port::DpB | Port::DpC | Port::DpD
    );
    let is_hdmi = matches!(port, Port::HdmiA | Port::HdmiB | Port::HdmiC);
    if !is_dp && !is_hdmi {
        return Err(GmaError::UnsupportedPort);
    }

    let trained_link = if is_dp {
        if port == Port::Edp {
            setup_edp_panel_sequencer(mmio, cpu);
            panel_power_on(mmio)?;
        }
        Some(train_haswell_dp(mmio, aux, cpu, port, ddi, mode)?)
    } else {
        let wrpll = calculate_hsw_wrpll(u64::from(mode.pixel_clock_khz) * 1_000)?;
        let (wrpll_reg, port_clk_sel_val) = allocate_wrpll(mmio, pipe);
        mmio.write32(wrpll_reg, wrpll.encode_ctl());
        mmio.posting_read(wrpll_reg);
        delay_us(20);
        let (_, _, _, port_clk_sel_reg) = ddi_regs_offsets(ddi);
        mmio.write32(port_clk_sel_reg, port_clk_sel_val);
        None
    };

    prepare_pipe(mmio, pipe, mode);
    let trans = Transcoder::for_output(pipe, ddi);
    let tregs = trans.regs();
    if let Some(clk_sel_reg) = tregs.clk_sel {
        mmio.write32(clk_sel_reg, trans_clk_sel_for_ddi(ddi));
    }

    if let Some(link) = trained_link {
        let mn = link.m_n(mode, 8);
        mmio.write32(tregs.data_m1, TRANS_DATA_M_TU_64 | mn.data_m);
        mmio.write32(tregs.data_n1, mn.data_n);
        mmio.write32(tregs.link_m1, mn.link_m);
        mmio.write32(tregs.link_n1, mn.link_n);
        mmio.write32(
            tregs.msa_misc,
            TRANS_MSA_MISC_SYNC_CLK | TRANS_MSA_MISC_8BPC,
        );
    }

    program_pipe(mmio, cpu, pipe, tregs, mode, surface, scaling)?;

    let ddi_select = match ddi {
        DdiPort::A => 0,
        DdiPort::B => DDI_FUNC_CTL_DDI_SELECT_B,
        DdiPort::C => DDI_FUNC_CTL_DDI_SELECT_C,
        DdiPort::D => DDI_FUNC_CTL_DDI_SELECT_D,
        DdiPort::E => return Err(GmaError::UnsupportedPort),
    };
    let mode_select = if is_dp {
        DDI_FUNC_CTL_MODE_DP_SST
    } else {
        DDI_FUNC_CTL_MODE_DVI
    };
    let sync_bits = ddi_func_sync_bits(mode);
    let edp_sel = if trans == Transcoder::Edp {
        edp_select_bits(cpu, pipe, scaled)
    } else {
        0
    };
    let port_width = if let Some(link) = trained_link {
        u32::from(link.lane_count.saturating_sub(1)) << 1
    } else {
        0
    };
    let ddi_func = ddi_select | mode_select | DDI_FUNC_CTL_BPC_8 | sync_bits | edp_sel | port_width;
    mmio.write32(tregs.ddi_func_ctl, ddi_func);
    mmio.write32(tregs.ddi_func_ctl, ddi_func | DDI_FUNC_CTL_ENABLE);

    mmio.write32(tregs.conf, TRANS_CONF_ENABLE);
    mmio.posting_read(tregs.conf);

    if ddi == DdiPort::A {
        let (_, dp_tp_ctl_reg, _, _) = ddi_regs_offsets(DdiPort::A);
        mmio.update32(
            dp_tp_ctl_reg,
            DP_TP_CTL_LINK_TRAIN_MASK,
            DP_TP_CTL_LINK_TRAIN_NORMAL,
        );
    }
    if is_hdmi {
        let (buf_ctl_reg, _, _, _) = ddi_regs_offsets(ddi);
        let cur = mmio.read32(buf_ctl_reg);
        mmio.write32(buf_ctl_reg, ddi_buf_ctl_hdmi_rmw(cur, true));
        mmio.posting_read(buf_ctl_reg);
        delay_us(600);
    }
    if port == Port::Edp {
        backlight_on(mmio, cpu, vbt);
    }
    Ok(())
}

fn disable_output_on(mmio: &Mmio, cpu: Cpu, pipe: Pipe, port: Port) -> Result<(), GmaError> {
    if port == Port::Vga {
        disable_pipe_planes_and_pfit(mmio, pipe);
        disable_pipe_transcoders(mmio, cpu, pipe);
        vga_off(mmio);
        return Ok(());
    }
    let ddi = DdiPort::from_port(port)?;
    if port == Port::Edp {
        panel_off(mmio);
    }
    disable_pipe_planes_and_pfit(mmio, pipe);
    disable_pipe_transcoders(mmio, cpu, pipe);
    digital_off(mmio, ddi);

    if matches!(port, Port::HdmiA | Port::HdmiB | Port::HdmiC) {
        let ddis: &[DdiPort] = if cpu.is_haswell_lp() {
            &[DdiPort::A, DdiPort::B, DdiPort::C]
        } else {
            &[DdiPort::A, DdiPort::B, DdiPort::C, DdiPort::D]
        };
        let mut wrpll1_used = false;
        let mut wrpll2_used = false;
        for &other in ddis {
            let (_, _, _, clk_sel_reg) = ddi_regs_offsets(other);
            match mmio.read32(clk_sel_reg) & PORT_CLK_SEL_MASK {
                PORT_CLK_SEL_WRPLL1 => wrpll1_used = true,
                PORT_CLK_SEL_WRPLL2 => wrpll2_used = true,
                _ => {}
            }
        }
        if !wrpll1_used {
            mmio.update32(WRPLL_CTL_1, WRPLL_CTL_ENABLE, 0);
        }
        if !wrpll2_used {
            mmio.update32(WRPLL_CTL_2, WRPLL_CTL_ENABLE, 0);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gma::dp_aux::{AuxRegs, haswell_aux_clock_div, haswell_aux_ctl_start_value};
    use crate::gma::panel::{LPT_PWM_GRANULARITY, SOUTH_CHICKEN2};

    #[test]
    fn haswell_pci_id_mapping_distinguishes_trad_ult_ulx() {
        assert_eq!(Cpu::from_haswell_pci_id(0x0412), Some(Cpu::Haswell));
        assert_eq!(Cpu::from_haswell_pci_id(0x0416), Some(Cpu::Haswell));
        assert_eq!(Cpu::from_haswell_pci_id(0x0d26), Some(Cpu::Haswell));
        assert_eq!(Cpu::from_haswell_pci_id(0x0a06), Some(Cpu::HaswellUlt));
        assert_eq!(Cpu::from_haswell_pci_id(0x0a16), Some(Cpu::HaswellUlt));
        assert_eq!(Cpu::from_haswell_pci_id(0x0a26), Some(Cpu::HaswellUlt));
        assert_eq!(Cpu::from_haswell_pci_id(0x0a0e), Some(Cpu::HaswellUlx));
        assert_eq!(Cpu::from_haswell_pci_id(0x0a1e), Some(Cpu::HaswellUlx));
        assert_eq!(Cpu::from_haswell_pci_id(0x1616), None);
        assert!(Cpu::Haswell.is_haswell() && !Cpu::Haswell.is_haswell_lp());
        assert!(Cpu::HaswellUlt.is_haswell() && Cpu::HaswellUlt.is_haswell_lp());
        assert!(Cpu::HaswellUlx.is_haswell() && Cpu::HaswellUlx.is_haswell_lp());
    }

    #[test]
    fn haswell_cdclk_rawclk_and_aux_dividers_match_libgfxinit() {
        assert_eq!(decode_cdclk_hz(Cpu::Haswell, 0), 450_000_000);
        assert_eq!(decode_cdclk_hz(Cpu::HaswellUlt, 0), 450_000_000);
        assert_eq!(decode_cdclk_hz(Cpu::HaswellUlx, 0), 450_000_000);
        assert_eq!(
            decode_cdclk_hz(Cpu::Haswell, LCPLL_CTL_CD_FREQ_SEL_HSW_ALT),
            540_000_000
        );
        assert_eq!(
            decode_cdclk_hz(Cpu::HaswellUlt, LCPLL_CTL_CD_FREQ_SEL_HSW_ALT),
            450_000_000
        );
        assert_eq!(
            decode_cdclk_hz(Cpu::HaswellUlx, LCPLL_CTL_CD_FREQ_SEL_HSW_ALT),
            337_500_000
        );
        assert_eq!(rawclk_hz(Cpu::Haswell), 125_000_000);
        assert_eq!(rawclk_hz(Cpu::HaswellUlt), 24_000_000);
        assert_eq!(rawclk_hz(Cpu::HaswellUlx), 24_000_000);

        assert_eq!(AuxRegs::haswell_for_port(Port::Edp).unwrap().ctl, 0x64010);
        assert_eq!(AuxRegs::haswell_for_port(Port::DpB).unwrap().ctl, 0xe4110);
        assert_eq!(AuxRegs::haswell_for_port(Port::DpC).unwrap().ctl, 0xe4210);
        assert_eq!(AuxRegs::haswell_for_port(Port::DpD).unwrap().ctl, 0xe4310);

        assert_eq!(
            haswell_aux_clock_div(Port::Edp, 450_000_000, 24_000_000),
            Ok(225)
        );
        assert_eq!(
            haswell_aux_clock_div(Port::Edp, 337_500_000, 24_000_000),
            Ok(169)
        );
        assert_eq!(
            haswell_aux_clock_div(Port::DpB, 450_000_000, 24_000_000),
            Ok(12)
        );
        assert_eq!(
            haswell_aux_clock_div(Port::DpB, 540_000_000, 125_000_000),
            Ok(63)
        );
        let ctl = haswell_aux_ctl_start_value(4, 225).unwrap();
        assert_eq!((ctl >> 26) & 3, 3);
        assert_eq!((ctl >> 16) & 0xf, 5);
        assert_eq!(ctl & 0x7ff, 225);
    }

    #[test]
    fn haswell_backlight_pwm_plan_handles_lp_and_trad_granularity_and_polarity() {
        let lp_low = HaswellBacklightPwmPlan::new(true, 200, false, 50).unwrap();
        assert!(!lp_low.use_16_granularity);
        assert_eq!(lp_low.pwm_period, 937);
        assert_eq!(lp_low.pwm_duty, 468);
        assert_eq!(
            lp_low.south_chicken2,
            PanelRegisterOp::Clear {
                register: SOUTH_CHICKEN2,
                mask: LPT_PWM_GRANULARITY,
            }
        );

        let lp_high = HaswellBacklightPwmPlan::new(true, 2000, true, 100).unwrap();
        assert!(lp_high.use_16_granularity);
        assert_eq!(lp_high.pwm_period, 750);
        assert_eq!(lp_high.pwm_duty, 750);
        assert_eq!(
            lp_high.south_chicken2,
            PanelRegisterOp::Set {
                register: SOUTH_CHICKEN2,
                mask: LPT_PWM_GRANULARITY,
            }
        );
        assert_eq!(
            lp_high.pch_ctl1,
            PanelRegisterOp::Write {
                register: BLC_PWM_PCH_CTL1,
                value: crate::gma::panel::BLM_PCH_POLARITY_LOW
                    | crate::gma::panel::BLM_PCH_OVERRIDE_ENABLE
                    | BLM_PCH_PWM_ENABLE,
            }
        );

        let trad = HaswellBacklightPwmPlan::new(false, 1000, false, 100).unwrap();
        assert!(!trad.use_16_granularity);
        assert_eq!(trad.pwm_period, 1054);
        assert_eq!(trad.pwm_duty, 1054);
    }

    #[test]
    fn vga_takes_the_dmt_modes_two_fdi_lanes_carry() {
        let lanes = |w, h| {
            let mode = crate::gma::edid::dmt_mode(w, h, 60).unwrap();
            VgaPlan::new(mode).map(|plan| plan.link.lane_count)
        };
        assert_eq!(lanes(1024, 768), Some(1));
        assert_eq!(lanes(1280, 1024), Some(2));
    }
}
