// SPDX-License-Identifier: MIT OR Apache-2.0
//! Gen9 DisplayPort SST, HDMI TMDS and board-wired eDP scanout.
//! Sequences follow libgfxinit's Skylake Power_And_Clocks, Connectors.DDI,
//! Transcoder and Pipe_Setup.

use crate::gma::ddi::{
    DpTrainingPattern, SKL_DPLL_CTRL2, SKL_DPLL_CTRL2_REG as route, SklDpll, SklDpllPlan,
    calculate_skl_hdmi_dpll, encode_dp_tp_ctl, skl_dp_dpll_ctrl1_update, skl_dpll_enable_ops,
    skl_hdmi_dpll_ctrl1_update,
};
use crate::gma::dp_aux::{
    AuxRegs, DPCD_RECEIVER_CAPS, DpLinkRate, PreEmphasis, ReceiverCaps, TrainSet, TrainingPattern,
    VoltageSwing, native_aux_read, native_aux_write,
};
use crate::gma::dp_training::{DpLinkConfig, link_config_candidates, train_ddi_link};
use crate::gma::framebuffer::{PixelFormat, Rotation, TilingMode};
use crate::gma::gmbus::{DDC_EDID_ADDRESS, DdcBus, GmbusPin, HardwareGmbus, read_base_edid};
use crate::gma::mmio::{Mmio, delay_us};
use crate::gma::mode::ModeFlags;
use crate::gma::panel::{
    PanelPowerDelays, PanelPowerPortSelect, PanelPowerRegs, panel_power_control_plan,
    panel_power_sequencer_plan,
};
use crate::gma::pipe::PipeConfig;
use crate::gma::power::{apply_panel_op, panel_power_on};
use crate::gma::regs::{GMCH_DATA_M, GMCH_M_N, GmchDpMnRegs, GmchPipeTimingRegs};
use crate::gma::scaler::{DestinationRect, ScalerPlan};
use crate::gma::types::{Pipe, Port};
use crate::gma::vbt::Vbt;
use crate::gma::{GmaContext, GmaError, Mode};
use fstart_core::mmio::MmioReadWrite;

mod converter;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};
use tock_registers::{register_bitfields, register_structs};

// Gen9 display MMIO offsets (all 32-bit).
const PWR_WELL: usize = 0x45404;
const FUSE_STATUS: usize = 0x42000;
const LCPLL1: usize = 0x46010;
const CDCLK: usize = 0x46000;
const DFSM: usize = 0x51000;
const DBUF: usize = 0x45008;
const MAILBOX: usize = 0x138124;
const DATA: usize = 0x138128;
const DATA1: usize = 0x13812c;
const TRANS_CLOCK: usize = 0x46140;
const DDI_FUNC: usize = 0x60400;
const PIPECONF: usize = 0x70008;
const PIPE_MISC: usize = 0x70030;
const PRIMARY_PLANE: usize = 0x70180;
const TIMING_BASE: usize = 0x60000;
const EDP_TIMING: usize = 0x6f000;
const EDP_CONF: usize = 0x7f008;
const DISPIO_CR_TX_BMU_CR0: usize = 0x6c00c;
const PCH_RAWCLK_FREQ: usize = 0xc6204;

#[derive(Clone, Copy)]
struct Scanout {
    pipe: usize,
    ddi: usize,
    panel: bool,
}

impl Scanout {
    fn new(pipe: Pipe, port: Port) -> Result<Self, GmaError> {
        Ok(Self {
            pipe: match pipe {
                Pipe::A => 0,
                Pipe::B => 1,
                Pipe::C => 2,
            },
            ddi: index(port)?,
            panel: port == Port::Edp,
        })
    }
    fn conf(self) -> usize {
        if self.panel {
            EDP_CONF
        } else {
            PIPECONF + self.pipe * 0x1000
        }
    }
    fn timing(self) -> usize {
        if self.panel {
            EDP_TIMING
        } else {
            TIMING_BASE + self.pipe * 0x1000
        }
    }
    fn func(self) -> usize {
        self.timing() + (DDI_FUNC - TIMING_BASE)
    }
    fn plane(self) -> usize {
        PRIMARY_PLANE + self.pipe * 0x1000
    }
    fn scaler(self) -> usize {
        0x68180 + self.pipe * 0x800
    }
    fn clock(self) -> usize {
        TRANS_CLOCK + 4 * self.pipe
    }
    fn pll(self) -> SklDpll {
        [SklDpll::Dpll1, SklDpll::Dpll2, SklDpll::Dpll3][self.pipe]
    }
    // DPLL0 is shared with CDCLK. The other sources belong to one pipe.
    fn route(self) -> ClockRoute {
        const ROUTES: [ClockRoute; 4] = [
            ClockRoute {
                gate: route::DDI_A_CLOCK_OFF::SET.value,
                select: route::DDI_A_SELECT,
                enable: route::DDI_A_SELECT_OVERRIDE::SET.value,
            },
            ClockRoute {
                gate: route::DDI_B_CLOCK_OFF::SET.value,
                select: route::DDI_B_SELECT,
                enable: route::DDI_B_SELECT_OVERRIDE::SET.value,
            },
            ClockRoute {
                gate: route::DDI_C_CLOCK_OFF::SET.value,
                select: route::DDI_C_SELECT,
                enable: route::DDI_C_SELECT_OVERRIDE::SET.value,
            },
            ClockRoute {
                gate: route::DDI_D_CLOCK_OFF::SET.value,
                select: route::DDI_D_SELECT,
                enable: route::DDI_D_SELECT_OVERRIDE::SET.value,
            },
        ];
        ROUTES[self.ddi]
    }
    fn buffer(self) -> usize {
        0x64000 + 0x100 * self.ddi
    }
}

#[derive(Clone, Copy)]
struct ClockRoute {
    gate: u32,
    select: tock_registers::fields::Field<u32, route::Register>,
    enable: u32,
}

impl ClockRoute {
    fn program(self, mmio: &Mmio, source: Option<SklDpll>) {
        let pll = match source {
            None => 0,
            Some(SklDpll::Dpll1) => 1,
            Some(SklDpll::Dpll2) => 2,
            Some(SklDpll::Dpll3) => 3,
        };
        // DDIx_CLOCK_OFF must stay set throughout the source change.
        mmio.update32(SKL_DPLL_CTRL2, 0, self.gate);
        mmio.posting_read(SKL_DPLL_CTRL2);
        mmio.update32(
            SKL_DPLL_CTRL2,
            self.select.val(3).value,
            self.select.val(pll).value | self.enable,
        );
        mmio.posting_read(SKL_DPLL_CTRL2);
        mmio.update32(SKL_DPLL_CTRL2, self.gate, 0);
        mmio.posting_read(SKL_DPLL_CTRL2);
    }
}

register_bitfields![u32,
    /// Display fuse straps, DFSM (0x51000, 32 bits).
    DisplayFuses [
        CDCLK_LIMIT OFFSET(23) NUMBITS(2) [
            Mhz675 = 0,
            Mhz540 = 1,
            Mhz450 = 2,
            Mhz337 = 3
        ]
    ],
    /// CDCLK_CTL (0x46000, 32 bits).
    CdclkControl [
        SELECT OFFSET(26) NUMBITS(2) [
            Mhz450 = 0,
            Mhz540 = 1,
            Mhz337 = 2,
            Mhz675 = 3
        ],
        DIVMUX_OVERRIDE OFFSET(19) NUMBITS(1) [],
        DECIMAL OFFSET(0) NUMBITS(11) []
    ],
    /// Pipe A primary plane control (0x70180, 32 bits).
    PlaneControl [
        ENABLE OFFSET(31) NUMBITS(1) [],
        FORMAT OFFSET(24) NUMBITS(4) [Xrgb8888 = 4],
        GAMMA_DISABLE OFFSET(13) NUMBITS(1) []
    ]
];

register_structs! {
    /// Pipe A's Gen9 primary plane registers, starting at 0x70180.
    PrimaryPlane {
        (0x00 => control: MmioReadWrite<u32, PlaneControl::Register>),
        (0x04 => _reserved0),
        (0x08 => stride: MmioReadWrite<u32>),
        (0x0c => position: MmioReadWrite<u32>),
        (0x10 => size: MmioReadWrite<u32>),
        (0x14 => _reserved1),
        (0x1c => surface: MmioReadWrite<u32>),
        (0x20 => _reserved2),
        (0x24 => offset: MmioReadWrite<u32>),
        (0x28 => _reserved3),
        (0x40 => aux_distance: MmioReadWrite<u32>),
        (0x44 => @END),
    }
}
const ENABLE: u32 = 1 << 31;
const RUNNING: u32 = 1 << 30;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cdclk {
    khz: u32,
    select: u32,
    voltage: u32,
}

const CLOCKS: [Cdclk; 4] = [
    Cdclk {
        khz: 337_500,
        select: CdclkControl::SELECT::Mhz337.value,
        voltage: 0,
    },
    Cdclk {
        khz: 450_000,
        select: CdclkControl::SELECT::Mhz450.value,
        voltage: 1,
    },
    Cdclk {
        khz: 540_000,
        select: CdclkControl::SELECT::Mhz540.value,
        voltage: 2,
    },
    Cdclk {
        khz: 675_000,
        select: CdclkControl::SELECT::Mhz675.value,
        voltage: 3,
    },
];

impl Cdclk {
    pub(crate) fn for_outputs(mmio: &Mmio, fastest_khz: u32) -> Result<Self, GmaError> {
        Self::select(fastest_khz, mmio.read32(DFSM))
    }

    fn select(fastest_khz: u32, dfsm: u32) -> Result<Self, GmaError> {
        let highest = 3 - DisplayFuses::CDCLK_LIMIT.read(dfsm) as usize;
        CLOCKS[..=highest]
            .iter()
            .copied()
            .find(|c| c.khz >= fastest_khz)
            .ok_or(GmaError::ModeUnavailable)
    }

    fn register(self) -> u32 {
        self.select | CdclkControl::DECIMAL.val((self.khz - 1_000) / 500).value
    }

    pub(crate) fn is_current(self, mmio: &Mmio) -> bool {
        let mask = CdclkControl::SELECT.val(3).value | CdclkControl::DECIMAL.val(0x7ff).value;
        mmio.read32(CDCLK) & mask == self.register()
    }

    pub(crate) fn apply(self, mmio: &Mmio) -> Result<(), GmaError> {
        if self.is_current(mmio) {
            return Ok(());
        }
        if pipes_running(mmio) {
            return Err(GmaError::HardwareError);
        }
        for _ in 0..20 {
            if cdclk_request(mmio, 3)? & 1 != 0 {
                // WaDisplay#1183: hold the CD clock mux while changing the
                // divider. With the 8.1 GHz VCO unchanged, DPLL0 stays on.
                let mux = CdclkControl::DIVMUX_OVERRIDE::SET.value;
                let fields =
                    CdclkControl::SELECT.val(3).value | CdclkControl::DECIMAL.val(0x7ff).value;
                mmio.update32(CDCLK, 0, mux);
                let _ = mmio.read32(CDCLK);
                mmio.update32(CDCLK, fields, 0);
                mmio.update32(CDCLK, 0, self.register());
                mmio.update32(CDCLK, mux, 0);
                let _ = mmio.read32(CDCLK);
                cdclk_request(mmio, self.voltage)?;
                if !self.is_current(mmio) {
                    return Err(GmaError::HardwareError);
                }
                mmio.update32(DBUF, 0, ENABLE);
                return wait(mmio, DBUF, RUNNING, RUNNING);
            }
            delay_us(10);
        }
        Err(GmaError::Timeout)
    }
}

pub(crate) fn supports_mode(mmio: &Mmio, mode: Mode) -> bool {
    mode.pixel_clock_khz != 0
        && !mode.flags.contains(ModeFlags::INTERLACE)
        && Cdclk::for_outputs(mmio, mode.pixel_clock_khz).is_ok()
}

fn pipes_running(mmio: &Mmio) -> bool {
    (0..3).any(|i| mmio.read32(PIPECONF + 0x1000 * i) & (ENABLE | RUNNING) != 0)
        || mmio.read32(EDP_CONF) & (ENABLE | RUNNING) != 0
}

fn wait(mmio: &Mmio, reg: usize, mask: u32, value: u32) -> Result<(), GmaError> {
    for _ in 0..2_000 {
        if mmio.read32(reg) & mask == value {
            return Ok(());
        }
        delay_us(10);
    }
    Err(GmaError::Timeout)
}

fn power_well(mmio: &Mmio, request: u32, fuse: u32) -> Result<(), GmaError> {
    mmio.update32(PWR_WELL, 0, request);
    wait(mmio, PWR_WELL, request >> 1, request >> 1)?;
    wait(mmio, FUSE_STATUS, fuse, fuse)
}

fn cdclk_request(mmio: &Mmio, data: u32) -> Result<u32, GmaError> {
    wait(mmio, MAILBOX, ENABLE, 0)?;
    mmio.write32(DATA, data);
    mmio.write32(DATA1, 0);
    mmio.write32(MAILBOX, ENABLE | 7);
    wait(mmio, MAILBOX, ENABLE, 0)?;
    Ok(mmio.read32(DATA))
}

fn index(port: Port) -> Result<usize, GmaError> {
    match port {
        Port::Edp => Ok(0),
        Port::DpB | Port::HdmiB => Ok(1),
        Port::DpC | Port::HdmiC => Ok(2),
        Port::DpD | Port::HdmiD => Ok(3),
        _ => Err(GmaError::UnsupportedPort),
    }
}

/// Initialize display power before probing. Start at the lowest CDCLK and
/// select the final clock after gathering all requested output modes.
pub(super) fn prepare(
    mmio: &Mmio,
    ports: impl Iterator<Item = Port>,
    vbt: Option<&[u8]>,
) -> Result<(), GmaError> {
    mmio.update32(0x46408, 0, 1 << 4); // PCH reset handshake
    wait(mmio, FUSE_STATUS, 1 << 27, 1 << 27)?;
    power_well(mmio, 1 << 29, 1 << 26)?;
    power_well(mmio, 1 << 1, 0)?;
    // Cold-only: don't clobber a pipe or DDI left running by another owner.
    if pipes_running(mmio) || (0..5).any(|i| mmio.read32(0x64000 + 0x100 * i) & ENABLE != 0) {
        return Err(GmaError::HardwareError);
    }
    // libgfxinit Connectors.Post_Reset_Off: Skylake leaves DDI A..E clocks
    // ungated out of reset (DPLL_CTRL2[19:15] = 0). Gate them off before
    // enabling/routing PLLs so DDIx_SELECT is never switched live.
    mmio.update32(SKL_DPLL_CTRL2, 0, 0x1f << 15);
    let _ = mmio.read32(SKL_DPLL_CTRL2);
    mmio.update32(LCPLL1, 0, ENABLE);
    wait(mmio, LCPLL1, RUNNING, RUNNING)?;
    mmio.update32(0x46430, 0, 1 << 13); // WaEnableChickenDCPR
    mmio.update32(0x45000, 0, ENABLE); // WaFbcWakeMemOn
    CLOCKS[0].apply(mmio)?;
    mmio.update32(DBUF, 0, ENABLE);
    wait(mmio, DBUF, RUNNING, RUNNING)?;
    power_well(mmio, 1 << 31, 1 << 25)?;
    mmio.update32(0x41000, 0, ENABLE); // disable legacy VGA plane
    mmio.update32(PCH_RAWCLK_FREQ, 0x3ff, 24);
    prepare_ports(mmio, ports, vbt)
}

pub(crate) fn prepare_ports(
    mmio: &Mmio,
    ports: impl Iterator<Item = Port>,
    vbt: Option<&[u8]>,
) -> Result<(), GmaError> {
    for port in ports {
        power_well(mmio, 1 << (3 + 2 * index(port)?), 0)?;
        if matches!(port, Port::DpB | Port::DpC | Port::DpD)
            && mmio.read32(Scanout::new(Pipe::A, port)?.buffer()) & ENABLE == 0
            && let Err(error) = converter::prepare(mmio, port)
        {
            fstart_log::warn!("intel-gma: LSPCON on {:?}: {}", port, error.as_str());
        }
        if port == Port::Edp {
            // coreboot graphics.c / libgfxinit: enable 4 lanes on DDI-A when DDI-E is unused.
            mmio.update32(0x64000, 0, 1 << 4);
            if let Err(error) = prepare_panel(mmio, vbt) {
                fstart_log::warn!(
                    "intel-gma: eDP panel preparation failed: {}",
                    error.as_str()
                );
            }
        }
    }
    Ok(())
}

/// Release driver-owned DDI power requests only after the connector's probe
/// and any teardown. A failed teardown may have left a live DDI buffer.
pub(crate) fn release_unused_ports(
    mmio: &Mmio,
    requested: impl Iterator<Item = Port>,
    active: impl Iterator<Item = Port>,
) {
    let needed = active
        .filter_map(|port| index(port).ok())
        .fold(0, |mask, ddi| mask | (1 << ddi));
    for ddi in requested.filter_map(|port| index(port).ok()) {
        if needed & (1 << ddi) == 0 && mmio.read32(0x64000 + 0x100 * ddi) & ENABLE == 0 {
            if ddi == 0 && mmio.read32(EDP_CONF) & (ENABLE | RUNNING) == 0 {
                let panel = PanelPowerRegs::PCH;
                if mmio.read32(panel.control) & 1 != 0 {
                    apply_panel_op(mmio, panel_power_control_plan(panel).panel_off);
                }
            }
            mmio.update32(PWR_WELL, 1 << (3 + 2 * ddi), 0);
        }
    }
}

// Desktop translation table, libgfxinit Skylake_Trans_DP. Slot 9 is for HDMI;
// the desktop DP PHY is limited to swing level 2.
const DP_TRANSLATIONS: [(u32, u32); 9] = [
    (0x00002016, 0x00a0),
    (0x00005012, 0x009b),
    (0x00007011, 0x0088),
    (0x80009010, 0x00c0),
    (0x00002016, 0x009b),
    (0x00005012, 0x0088),
    (0x80007011, 0x00c0),
    (0x00002016, 0x00df),
    (0x80005012, 0x00c0),
];

fn is_mobile_gen9() -> bool {
    matches!(
        fstart_arch::x86::cpuid(1).0 & 0x0fff_0ff0,
        0x406e0 | 0x806e0
    )
}

fn is_ulx(ctx: &GmaContext<'_>) -> bool {
    let gpu = fstart_pci::ecam::EcamDevice::new_address(ctx.resources.pci_bdf);
    matches!(
        gpu.read16(2),
        0x190e | 0x1915 | 0x191e | 0x590e | 0x5915 | 0x591e
    )
}

fn program_tx_bmu(mmio: &Mmio, cpu: crate::gma::types::Cpu, ulx: bool) {
    use crate::gma::types::Cpu;
    // libgfxinit `HW.GFX.GMA.Connectors.DDI.Initialize` (`Has_Iboost_Config`):
    // clear balance-leg disable bits [27:23] and program DDI_Buffer_Iboost
    // across all five balance-leg select fields [22:8].
    const MASK_UNSET: u32 =
        (0x1f << 23) | (0x7 << 20) | (0x7 << 17) | (0x7 << 14) | (0x7 << 11) | (0x7 << 8);
    let iboost: u32 = if ulx || (cpu == Cpu::Kabylake && is_mobile_gen9()) {
        3
    } else {
        1
    };
    let mask_set =
        (iboost << 20) | (iboost << 17) | (iboost << 14) | (iboost << 11) | (iboost << 8);
    mmio.update32(DISPIO_CR_TX_BMU_CR0, MASK_UNSET, mask_set);
}

fn dp_translations(
    cpu: crate::gma::types::Cpu,
    low_swing: bool,
    ulx: bool,
) -> ([(u32, u32); 10], usize) {
    dp_translations_for(cpu, low_swing, ulx, is_mobile_gen9())
}

fn dp_translations_for(
    cpu: crate::gma::types::Cpu,
    low_swing: bool,
    ulx: bool,
    mobile: bool,
) -> ([(u32, u32); 10], usize) {
    use crate::gma::types::Cpu;
    if ulx && low_swing {
        // libgfxinit Skylake_Y_Trans_EDP (all 10 slots, including VS level 3).
        return (
            [
                (0x18, 0x00a8),
                (0x4013, 0x00ab),
                (0x7011, 0x00a4),
                (0x9010, 0x00df),
                (0x18, 0x00aa),
                (0x6013, 0x00a4),
                (0x7011, 0x009d),
                (0x18, 0x00a0),
                (0x6012, 0x00df),
                (0x18, 0x008a),
            ],
            10,
        );
    }
    if low_swing {
        // libgfxinit Skylake_Trans_EDP / Skylake_U_Trans_EDP (all 10 slots).
        return (
            [
                (0x18, 0x00a8),
                (0x4013, 0x00a9),
                (0x7011, 0x00a2),
                (0x9010, 0x009c),
                (0x18, 0x00a9),
                (0x6013, 0x00a2),
                (0x7011, 0x00a6),
                (if mobile { 0x2016 } else { 0x18 }, 0x00ab),
                (if mobile { 0x5013 } else { 0x7013 }, 0x009f),
                (0x18, 0x00df),
            ],
            10,
        );
    }
    let mut table = [(0, 0); 10];
    if ulx {
        table[..9].copy_from_slice(&[
            (0x1017, 0x00a1),
            (0x5012, 0x0088),
            (0x80007011, 0x00cd),
            (0x8000800f, 0x00c0),
            (0x1017, 0x009d),
            (0x80005012, 0x00c0),
            (0x80007011, 0x00c0),
            (0x18, 0x0088),
            (0x80005012, 0x00c0),
        ]);
        if cpu == Cpu::Kabylake {
            table[7] = (0x1017, 0x004c);
        }
        return (table, 9);
    }
    if !mobile {
        table[..9].copy_from_slice(&DP_TRANSLATIONS);
        if cpu == Cpu::Kabylake {
            table[6].0 = 0x00007011;
            table[7].1 = 0x0097;
        }
        return (table, 9);
    }
    // libgfxinit's U-series table. Use the standard DP electrical levels;
    // boards with low-swing eDP wiring select the 10-slot table above via VBT.
    table[..9].copy_from_slice(&[
        (0x201b, 0x00a2),
        (0x5012, 0x0088),
        (0x80007011, 0x00cd),
        (0x80009010, 0x00c0),
        (0x201b, 0x009d),
        (0x80005012, 0x00c0),
        (0x80007011, 0x00c0),
        (0x2016, 0x0088),
        (0x80005012, 0x00c0),
    ]);
    if cpu == Cpu::Kabylake {
        table[0].1 = 0x00a1;
        table[7].1 = 0x004f;
    }
    (table, 9)
}

fn prepare_panel(mmio: &Mmio, vbt: Option<&[u8]>) -> Result<(), GmaError> {
    // Only power an explicitly selected eDP port with a VBT, not a guessed
    // panel on a desktop's unused DDI A.
    let (delays, _, _) = panel_policy(vbt)?;
    let regs = PanelPowerRegs::PCH;
    // Do not change timing registers while the sequencer is running.
    if mmio.read32(regs.control) & 1 == 0 {
        // T11/T12 is hundreds of milliseconds on some panels, unlike a
        // normal display register handshake. Wait up to two seconds.
        let mut idle = false;
        for _ in 0..20_000 {
            if mmio.read32(regs.status) & ((3 << 28) | (1 << 27)) == 0 {
                idle = true;
                break;
            }
            delay_us(100);
        }
        if !idle {
            return Err(GmaError::Timeout);
        }
        let plan = panel_power_sequencer_plan(regs, delays, PanelPowerPortSelect::DpA, true, true);
        for op in [
            plan.control,
            plan.on_delays,
            plan.off_delays,
            plan.cycle_delay,
        ] {
            apply_panel_op(mmio, op);
        }
    }
    panel_power_on(mmio, regs)
}

fn panel_policy(vbt: Option<&[u8]>) -> Result<(PanelPowerDelays, u8, bool), GmaError> {
    vbt.and_then(|bytes| Vbt::parse(bytes).ok())
        .and_then(|vbt| vbt.edp_policy())
        .ok_or(GmaError::InvalidConfig)
}

fn enable_panel_backlight(mmio: &Mmio, vbt: Option<&[u8]>) -> Result<(), GmaError> {
    let pwm = vbt
        .and_then(|bytes| Vbt::parse(bytes).ok())
        .and_then(|vbt| vbt.lfp_panel_metadata().ok())
        .and_then(|panel| panel.backlight)
        .filter(|pwm| pwm.is_pwm() && pwm.pwm_freq_hz != 0)
        .ok_or(GmaError::UnsupportedPort)?;
    // Sunrise Point PWM uses 24 MHz and the strap-selected 16/128 prescaler.
    let prescale = if mmio.read32(0xc2000) & 1 == 0 {
        16
    } else {
        128
    };
    let divisor = u32::from(pwm.pwm_freq_hz) * prescale;
    let period = ((24_000_000 + divisor / 2) / divisor).min(0xffff);
    if period == 0 {
        return Err(GmaError::InvalidConfig);
    }
    mmio.update32(0xc8250, ENABLE, 0);
    mmio.write32(0xc8254, (period << 16) | period);
    mmio.update32(
        0xc8250,
        (1 << 30) | (1 << 29),
        ENABLE | (u32::from(pwm.active_low_pwm) << 29),
    );
    let _ = mmio.read32(0xc8250);
    apply_panel_op(
        mmio,
        panel_power_control_plan(PanelPowerRegs::PCH).backlight_on,
    );
    fstart_log::debug!(
        "intel-gma: eDP backlight ctl1={:#x} ctl2={:#x} pp_ctl={:#x}",
        mmio.read32(0xc8250),
        mmio.read32(0xc8254),
        mmio.read32(PanelPowerRegs::PCH.control)
    );
    Ok(())
}

fn initialize_hdmi(
    ctx: &GmaContext<'_>,
    out: Scanout,
    port: Port,
    mode: Mode,
    stride: u32,
    rect: Option<DestinationRect>,
) -> Result<(), GmaError> {
    let mmio = ctx.mmio();
    let clock = calculate_skl_hdmi_dpll(u64::from(mode.pixel_clock_khz) * 1000)?;
    let translations = 0x64e00 + 0x60 * out.ddi;
    // SKL/KBL desktop/ULT default HDMI translation 0 goes in the dedicated
    // TMDS slot 9; translation select bits are not used in HDMI mode.
    mmio.write32(translations + 9 * 8, 0x00000018);
    mmio.write32(
        translations + 9 * 8 + 4,
        if is_ulx(ctx) { 0x000000a1 } else { 0x000000ac },
    );
    program_link_clock(&mmio, out, LinkClock::Hdmi(clock))?;
    let sink = if hdmi_sink(ctx, port)? {
        OutputLink::Hdmi
    } else {
        OutputLink::Dvi
    };
    program_pipe(ctx, out, mode, sink, stride, rect)?;
    mmio.update32(out.buffer(), (0xf << 24) | (1 << 16), ENABLE);
    let _ = mmio.read32(out.buffer());
    delay_us(600);
    Ok(())
}

fn hdmi_sink(ctx: &GmaContext<'_>, port: Port) -> Result<bool, GmaError> {
    let pin = match port {
        Port::HdmiB => GmbusPin::DigitalB,
        Port::HdmiC => GmbusPin::DigitalC,
        Port::HdmiD => GmbusPin::DigitalD,
        _ => return Err(GmaError::UnsupportedPort),
    };
    // SAFETY: the checked IGD BAR is live, with the PCH DDC block mapped.
    let mut bus = unsafe { HardwareGmbus::pch(ctx.resources.gtt_mmio_base, pin) };
    let mut base = [0; 128];
    let edid = read_base_edid(&mut bus, &mut base)?;
    for i in 1..=edid.extension_count().min(8) {
        let mut ext = [0; 128];
        if bus.read_edid_block(DDC_EDID_ADDRESS, i, &mut ext).is_ok() && cta_has_hdmi(&ext) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn cta_has_hdmi(block: &[u8; 128]) -> bool {
    if block[0] != 2 || block[1] < 3 || !crate::gma::edid::extension_is_valid(block) {
        return false;
    }
    let end = usize::from(block[2]);
    if !(4..=127).contains(&end) {
        return false;
    }
    let mut collection = &block[4..end];
    while let Some((&header, rest)) = collection.split_first() {
        let len = usize::from(header & 31);
        let Some((data, next)) = rest.split_at_checked(len) else {
            return false;
        };
        if header >> 5 == 3 && matches!(data.get(..3), Some([3, 12, 0] | [0xd8, 0x5d, 0xc4])) {
            return true;
        }
        collection = next;
    }
    false
}

#[repr(C)]
#[derive(zerocopy::IntoBytes, zerocopy::Immutable)]
struct AviDipPacket {
    packet_type: u8,
    version: u8,
    length: u8,
    /// Intel's DIP RAM inserts one pad byte between HB2 and the checksum.
    _pad: u8,
    checksum: u8,
    data_byte_1: u8,
    data_byte_2: u8,
    data_byte_3: u8,
    rest: [u8; 24],
}
const _: () = assert!(core::mem::size_of::<AviDipPacket>() == 32);

fn avi_packet(mode: Mode) -> AviDipPacket {
    let aspect = if u32::from(mode.hdisplay) * 9 == u32::from(mode.vdisplay) * 16 {
        2 << 4
    } else if u32::from(mode.hdisplay) * 3 == u32::from(mode.vdisplay) * 4 {
        1 << 4
    } else {
        0
    };
    let mut packet = AviDipPacket {
        packet_type: 0x82,
        version: 2,
        length: 13,
        _pad: 0,
        checksum: 0,
        data_byte_1: 0,
        data_byte_2: aspect,
        data_byte_3: 2 << 2, // full-range RGB framebuffer
        rest: [0; 24],
    };
    let sum = zerocopy::IntoBytes::as_bytes(&packet)
        .iter()
        .copied()
        .fold(0u8, u8::wrapping_add);
    packet.checksum = 0u8.wrapping_sub(sum);
    packet
}

fn program_avi(mmio: &Mmio, timing: usize, mode: Mode) {
    mmio.write32(timing + 0x200, 0);
    let packet = avi_packet(mode);
    let words = <[zerocopy::little_endian::U32] as zerocopy::FromBytes>::ref_from_bytes(
        zerocopy::IntoBytes::as_bytes(&packet),
    )
    .expect("32-byte AVI packet");
    for (i, word) in words.iter().enumerate() {
        mmio.write32(timing + 0x220 + i * 4, word.get());
    }
    mmio.write32(timing + 0x200, 1 << 12);
}

fn program_watermarks(mmio: &Mmio, pipe: usize) {
    // libgfxinit's disjoint DBUF entries: each pipe gets 169 blocks.
    for (buf, wm, first, count) in [
        (0x7027c, 0x70240, 0, 150),
        (0x7037c, 0x70340, 150, 11),
        (0x7017c, 0x70140, 161, 8),
    ] {
        let first = first + pipe as u32 * 169;
        mmio.write32(buf + pipe * 0x1000, ((first + count - 1) << 16) | first);
        let offset = wm + pipe * 0x1000;
        mmio.write32(offset, ENABLE | (2 << 14) | count);
        for level in 1..8 {
            mmio.write32(offset + level * 4, 0);
        }
    }
}

fn level(set: TrainSet) -> usize {
    match set.voltage_swing {
        VoltageSwing::Level0 => set.pre_emphasis as usize,
        VoltageSwing::Level1 => 4 + (set.pre_emphasis as usize).min(2),
        VoltageSwing::Level2 => 7 + usize::from(set.pre_emphasis != PreEmphasis::Level0),
        VoltageSwing::Level3 => 9,
    }
}

fn transport(mmio: &Mmio, buf: usize, link: DpLinkConfig, pattern: DpTrainingPattern) {
    mmio.write32(
        buf + 0x40,
        encode_dp_tp_ctl(true, false, false, link.enhanced_framing, false, pattern),
    );
}

fn disable_link(mmio: &Mmio, out: Scanout) -> Result<(), GmaError> {
    let buf = out.buffer();
    let enabled = mmio.read32(buf) & ENABLE != 0;
    mmio.update32(buf, ENABLE, 0);
    mmio.update32(buf + 0x40, ENABLE, 0);
    if enabled {
        wait(mmio, buf, 1 << 7, 1 << 7)?;
    }
    let route = out.route();
    let selected_pll = route.select.read(mmio.read32(SKL_DPLL_CTRL2));
    mmio.update32(SKL_DPLL_CTRL2, 0, route.gate);
    // DPLL0 also supplies CDCLK; never disable it during panel teardown.
    if selected_pll != 0 {
        mmio.update32(out.pll().registers().ctl, ENABLE, 0);
    }
    Ok(())
}

pub(super) fn disable(mmio: &Mmio, pipe: Pipe, port: Port) -> Result<(), GmaError> {
    let out = Scanout::new(pipe, port)?;
    if out.panel {
        let panel = panel_power_control_plan(PanelPowerRegs::PCH);
        apply_panel_op(mmio, panel.backlight_off);
        mmio.update32(0xc8250, ENABLE, 0);
    }
    // SAFETY: prepare validated and powered the Gen9 display BAR.
    let plane = unsafe { mmio.reg_block::<PrimaryPlane>(out.plane()) };
    plane.control.modify(PlaneControl::ENABLE::CLEAR);
    plane.surface.set(0);
    let _ = plane.surface.get();
    mmio.write32(out.scaler(), 0);
    mmio.write32(out.scaler() - 0xc, 0); // latch scaler disable
    mmio.update32(out.conf(), ENABLE, 0);
    wait(mmio, out.conf(), RUNNING, 0)?;
    mmio.write32(out.func(), 0);
    mmio.write32(out.timing() + 0x200, 0); // VIDEO_DIP_CTL
    if !out.panel {
        mmio.write32(out.clock(), 0);
    }
    disable_link(mmio, out)?;
    if out.panel {
        apply_panel_op(
            mmio,
            panel_power_control_plan(PanelPowerRegs::PCH).panel_off,
        );
    }
    Ok(())
}

enum LinkClock {
    Dp(DpLinkRate),
    Hdmi(SklDpllPlan),
}

fn dpll0_matches_dp_rate(mmio: &Mmio, rate: DpLinkRate) -> Result<bool, GmaError> {
    let (ctrl, clear, value) = skl_dp_dpll_ctrl1_update(SklDpll::Dpll1, rate)?;
    let shift = SklDpll::Dpll1.registers().ctrl1_shift;
    let mask = (clear >> shift) | 1; // HDMI_MODE | SSC | LINK_RATE | OVERRIDE
    let expected = value >> shift;
    Ok((mmio.read32(ctrl) & mask) == expected)
}

fn program_link_clock(mmio: &Mmio, out: Scanout, clock: LinkClock) -> Result<(), GmaError> {
    let pll = out.pll();
    // DPLL0 is already running for CDCLK. Only reuse DPLL0 for eDP if its
    // current link rate already matches; otherwise allocate a configurable
    // DPLL (matching libgfxinit hw-gfx-gma-plls.adb) rather than mutating
    // live DPLL0.
    let use_dpll0 = match clock {
        LinkClock::Dp(rate) if out.panel => dpll0_matches_dp_rate(mmio, rate)?,
        _ => false,
    };
    if use_dpll0 {
        wait(mmio, LCPLL1, RUNNING, RUNNING)?;
    } else {
        let (enable, bit, status, lock) = skl_dpll_enable_ops(pll);
        mmio.update32(enable, bit, 0);
        let _ = mmio.read32(enable);
        let (ctrl, clear, value) = match clock {
            LinkClock::Dp(rate) => skl_dp_dpll_ctrl1_update(pll, rate)?,
            LinkClock::Hdmi(plan) => {
                let regs = pll.registers();
                let ctrl1 = skl_hdmi_dpll_ctrl1_update(pll);
                mmio.update32(ctrl1.0, ctrl1.1, ctrl1.2);
                mmio.write32(regs.cfgr1, plan.encode_cfgr1());
                mmio.write32(regs.cfgr2, plan.encode_cfgr2());
                let _ = mmio.read32(ctrl1.0);
                let _ = mmio.read32(regs.cfgr1);
                let _ = mmio.read32(regs.cfgr2);
                ctrl1
            }
        };
        if matches!(clock, LinkClock::Dp(_)) {
            mmio.update32(ctrl, clear, value);
            let _ = mmio.read32(ctrl);
        }
        mmio.update32(enable, 0, bit);
        let _ = mmio.read32(enable);
        wait(mmio, status, lock, lock)?;
    }
    out.route().program(mmio, (!use_dpll0).then_some(pll));
    Ok(())
}

pub(super) fn init(ctx: &mut GmaContext<'_>, mode: Mode) -> Result<(), GmaError> {
    let port = super::selected_port(ctx)?;
    let out = Scanout::new(ctx.pipe, port)?;
    let surface = ctx.surface;
    let stride = surface.stride_bytes()?;
    let mmio = ctx.mmio();
    let active_cdclk = CdclkControl::DECIMAL.read(mmio.read32(CDCLK)) * 500 + 1_000;
    if !supports_mode(&mmio, mode)
        || mode.pixel_clock_khz > active_cdclk
        || surface.width > u32::from(mode.hdisplay)
        || surface.height > u32::from(mode.vdisplay)
        || surface.tiling != TilingMode::Linear
        || surface.rotation != Rotation::None
        || surface.pixel_format != PixelFormat::Xrgb8888
        || stride % 64 != 0
        || surface.start_x != 0
        || surface.start_y != 0
    {
        return Err(GmaError::ModeUnavailable);
    }
    let scaling = ScalerPlan::resolve(
        ctx.config.cpu,
        ctx.pipe,
        surface,
        mode,
        ctx.config.framebuffer.scaling,
    );
    let rect = if scaling.requires_scaling {
        let rect = scaling.constrained_destination_rect()?;
        let vertical_limit = if out.pipe == 2 && surface.width > 2048 {
            199
        } else {
            299
        };
        if rect.width * 100 > surface.width * 299
            || rect.height * 100 > surface.height * vertical_limit
        {
            return Err(GmaError::ModeUnavailable);
        }
        Some(rect)
    } else {
        None
    };
    let ulx = is_ulx(ctx);
    program_tx_bmu(&mmio, ctx.config.cpu, ulx);
    if matches!(port, Port::HdmiB | Port::HdmiC | Port::HdmiD) {
        return initialize_hdmi(ctx, out, port, mode, stride, rect);
    }
    let (bpc, low_swing) = if out.panel {
        let (_, bpc, low_swing) = panel_policy(ctx.config.vbt)?;
        prepare_panel(&mmio, ctx.config.vbt)?;
        (bpc.min(8), low_swing)
    } else {
        (8, false)
    };
    let aux = AuxRegs::gen9_for_port(port)?;
    let mut bytes = [0; 15];
    native_aux_read(&mmio, aux, DPCD_RECEIVER_CAPS, &mut bytes)?;
    let mut caps = ReceiverCaps::parse(&bytes)?;
    if out.panel && mmio.read32(out.buffer()) & (1 << 4) == 0 {
        caps.max_lane_count = caps.max_lane_count.min(2);
    }
    if bytes[0] >= 0x11 {
        native_aux_write(&mmio, aux, 0x600, &[1])?;
        delay_us(1_000);
    }
    let links = link_config_candidates(caps, mode, true)?;
    let max_vs = if out.panel && low_swing {
        VoltageSwing::Level3
    } else {
        VoltageSwing::Level2
    };
    fstart_log::info!(
        "intel-gma: gen9 {:?} bpc={} low_swing={} max_vs={} dpcd rev={:#x} max_rate={:#x} max_lanes={} candidates={}",
        port,
        bpc,
        low_swing,
        max_vs as u8,
        bytes[0],
        caps.max_link_rate.dpcd_code(),
        caps.max_lane_count,
        links.len()
    );
    let trans_base = 0x64e00 + 0x60 * out.ddi;
    let (translations, count) = dp_translations(ctx.config.cpu, low_swing, ulx);
    for (slot, &(low, high)) in translations[..count].iter().enumerate() {
        mmio.write32(trans_base + 8 * slot, low);
        mmio.write32(trans_base + 8 * slot + 4, high);
    }
    let buf = out.buffer();
    let mut trained = None;
    let mut error = GmaError::ModeUnavailable;
    for i in 0..links.len() {
        let link = links.get(i).ok_or(GmaError::InvalidConfig)?;
        if matches!(link.link_rate, DpLinkRate::Unknown(_)) {
            continue;
        }
        let result: Result<(), GmaError> = (|| {
            program_link_clock(&mmio, out, LinkClock::Dp(link.link_rate))?;
            train_ddi_link(
                &mmio,
                port,
                link,
                max_vs,
                |pattern| {
                    let pattern = match pattern {
                        TrainingPattern::Pattern1 => DpTrainingPattern::Pattern1,
                        TrainingPattern::Pattern2 => DpTrainingPattern::Pattern2,
                        TrainingPattern::Pattern3 => DpTrainingPattern::Pattern3,
                        _ => return Err(GmaError::InvalidConfig),
                    };
                    transport(&mmio, buf, link, pattern);
                    Ok(())
                },
                |levels| {
                    let was_enabled = mmio.read32(buf) & ENABLE != 0;
                    mmio.update32(
                        buf,
                        (0xf << 24) | (1 << 16) | (7 << 1),
                        ENABLE
                            | ((level(levels) as u32) << 24)
                            | (u32::from(link.lane_count - 1) << 1),
                    );
                    let _ = mmio.read32(buf);
                    if !was_enabled {
                        delay_us(600);
                    }
                    Ok(())
                },
            )?;
            transport(&mmio, buf, link, DpTrainingPattern::Idle);
            if !out.panel {
                wait(&mmio, buf + 0x44, 1 << 25, 1 << 25)?;
            }
            transport(&mmio, buf, link, DpTrainingPattern::None);
            Ok(())
        })();
        match result {
            Ok(()) => {
                trained = Some(link);
                break;
            }
            Err(e) => {
                fstart_log::warn!(
                    "intel-gma: gen9 {:?} train rate={:#x} lanes={} failed: {} (ctrl1={:#x} ctrl2={:#x} stat={:#x} buf={:#x} tp={:#x} pwr={:#x} pp={:#x})",
                    port,
                    link.link_rate.dpcd_code(),
                    link.lane_count,
                    e.as_str(),
                    mmio.read32(0x6c058),
                    mmio.read32(SKL_DPLL_CTRL2),
                    mmio.read32(0x6c060),
                    mmio.read32(buf),
                    mmio.read32(buf + 0x40),
                    mmio.read32(PWR_WELL),
                    mmio.read32(PanelPowerRegs::PCH.status)
                );
                error = e;
                // Only tear down the DDI link/PLL between candidates so the
                // eDP panel stays powered and in DPCD D0 for the next try.
                let _ = disable_link(&mmio, out);
            }
        }
    }
    let Some(link) = trained else {
        let _ = disable(&mmio, ctx.pipe, port);
        return Err(error);
    };
    let result: Result<(), GmaError> = (|| {
        program_pipe(ctx, out, mode, OutputLink::Dp(link, bpc), stride, rect)?;
        if out.panel {
            enable_panel_backlight(&mmio, ctx.config.vbt)?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        let _ = disable(&mmio, ctx.pipe, port);
        return Err(e);
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum OutputLink {
    Dp(DpLinkConfig, u8),
    Hdmi,
    Dvi,
}

fn program_pipe(
    ctx: &GmaContext<'_>,
    out: Scanout,
    mode: Mode,
    link: OutputLink,
    stride: u32,
    scaler: Option<DestinationRect>,
) -> Result<(), GmaError> {
    let mmio = ctx.mmio();
    let timing = PipeConfig::new(ctx.pipe, mode);
    let source = PipeConfig::surface_source(ctx.surface)?;
    if !out.panel {
        mmio.write32(out.clock(), ((out.ddi as u32) + 1) << 29);
    }
    // SAFETY: Gen9 timing and DP ratios retain the same 32-bit layouts as the shared blocks.
    let regs = unsafe { mmio.reg_block::<GmchPipeTimingRegs>(out.timing()) };
    regs.htotal.set(timing.htotal());
    regs.hblank.set(timing.hblank());
    regs.hsync.set(timing.hsync());
    regs.vtotal.set(timing.vtotal());
    regs.vblank.set(timing.vblank());
    regs.vsync.set(timing.vsync());
    // The pipe source lives on the selected pipe even when using transcoder eDP.
    mmio.write32(TIMING_BASE + out.pipe * 0x1000 + 0x1c, source);
    let link_bits = if let OutputLink::Dp(link, bpc) = link {
        let mn = link.m_n(mode, u64::from(bpc));
        let ratios = unsafe { mmio.reg_block::<GmchDpMnRegs>(out.timing() + 0x30) };
        ratios
            .data_m
            .set(GMCH_DATA_M::TU_SIZE.val(63).value | mn.data_m);
        ratios.data_n.write(GMCH_M_N::VALUE.val(mn.data_n));
        ratios.link_m.write(GMCH_M_N::VALUE.val(mn.link_m));
        ratios.link_n.write(GMCH_M_N::VALUE.val(mn.link_n));
        let six_bpc = bpc == 6;
        mmio.write32(out.func() + 0x10, if six_bpc { 1 } else { (1 << 5) | 1 });
        (2 << 24) | (u32::from(six_bpc) << 21) | (u32::from(link.lane_count - 1) << 1)
    } else if matches!(link, OutputLink::Hdmi) {
        program_avi(&mmio, out.timing(), mode);
        0 // HDMI TMDS, 8 bpc
    } else {
        mmio.write32(out.timing() + 0x200, 0); // no packets on DVI
        1 << 24
    };
    let panel_select = if out.panel && (out.pipe != 0 || scaler.is_some()) {
        (4 + out.pipe as u32) << 12
    } else {
        0
    };
    mmio.write32(
        out.func(),
        ENABLE
            | ((out.ddi as u32) << 28)
            | link_bits
            | panel_select
            | (u32::from(mode.flags.contains(ModeFlags::PVSYNC)) << 17)
            | (u32::from(mode.flags.contains(ModeFlags::PHSYNC)) << 16),
    );
    if let Some(rect) = scaler {
        // Gen9 pipe scaler, extended mode on A/B (C has only one scaler).
        mmio.write32(
            out.scaler(),
            ENABLE | if out.pipe < 2 { 1 << 28 } else { 0 },
        );
        mmio.write32(out.scaler() - 0x10, (rect.x << 16) | rect.y);
        mmio.write32(out.scaler() - 0xc, (rect.width << 16) | rect.height);
    }
    program_watermarks(&mmio, out.pipe);
    // Gen9 places BPC and dithering in PIPE_MISC (bits [7:5] BPC, bit 4
    // DITHER_ENABLE); TRANS_CONF bit 4 is reserved.
    let pipe_misc = if matches!(link, OutputLink::Dp(_, 6)) {
        (2 << 5) | (1 << 4)
    } else {
        0
    };
    mmio.write32(PIPE_MISC + out.pipe * 0x1000, pipe_misc);
    mmio.write32(out.conf(), ENABLE);
    let _ = mmio.read32(out.conf());
    wait(&mmio, out.conf(), RUNNING, RUNNING)?;
    // SAFETY: the Gen9 display BAR and selected primary plane are live.
    let plane = unsafe { mmio.reg_block::<PrimaryPlane>(out.plane()) };
    plane.aux_distance.set(0);
    plane.offset.set(0);
    plane
        .size
        .set(((ctx.surface.height - 1) << 16) | (ctx.surface.width - 1));
    plane.stride.set(stride / 64);
    plane.position.set(0);
    plane.control.write(
        PlaneControl::ENABLE::SET
            + PlaneControl::FORMAT::Xrgb8888
            + PlaneControl::GAMMA_DISABLE::SET,
    );
    plane.surface.set(ctx.surface.plane_surface_offset());
    let _ = plane.surface.get();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdmi_requires_a_valid_cta_vendor_block_and_avi_has_a_checksum() {
        let mut ext = [0u8; 128];
        ext[..8].copy_from_slice(&[2, 3, 8, 0, 0x63, 3, 12, 0]);
        ext[127] = 0u8.wrapping_sub(ext.iter().copied().fold(0, u8::wrapping_add));
        assert!(cta_has_hdmi(&ext));
        ext[6] = 0;
        assert!(!cta_has_hdmi(&ext));
        let packet = avi_packet(Mode::XGA_1024X768_60);
        let bytes = zerocopy::IntoBytes::as_bytes(&packet);
        assert_eq!(&bytes[..4], &[0x82, 2, 13, 0]);
        assert_eq!(bytes[..18].iter().copied().fold(0, u8::wrapping_add), 0);
    }

    #[test]
    fn low_swing_edp_exposes_all_ten_translation_slots_and_level3_maps_to_slot_9() {
        use crate::gma::types::Cpu;

        let (kbl_u_edp, count) = dp_translations_for(Cpu::Kabylake, true, false, true);
        assert_eq!(count, 10);
        assert_eq!(kbl_u_edp[9], (0x18, 0x00df));

        let (kbl_y_edp, count) = dp_translations_for(Cpu::Kabylake, true, true, true);
        assert_eq!(count, 10);
        assert_eq!(kbl_y_edp[9], (0x18, 0x008a));

        let (_, dp_count) = dp_translations_for(Cpu::Kabylake, false, false, true);
        assert_eq!(dp_count, 9);

        assert_eq!(
            level(TrainSet {
                voltage_swing: VoltageSwing::Level2,
                pre_emphasis: PreEmphasis::Level0,
            }),
            7
        );
        assert_eq!(
            level(TrainSet {
                voltage_swing: VoltageSwing::Level2,
                pre_emphasis: PreEmphasis::Level1,
            }),
            8
        );
        assert_eq!(
            level(TrainSet {
                voltage_swing: VoltageSwing::Level3,
                pre_emphasis: PreEmphasis::Level0,
            }),
            9
        );
    }
}
