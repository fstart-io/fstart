//! DDR IO parameter optimization (DIMM ODT, drive strength, Tx EQ, read ODT,
//! and Rx bias). SComp and RxEq are off by default in shipped MRC policy.

use super::{
    ber_margin::{LimitKind, LimitParam, MarginLimits, measure_byte},
    centering::EyeMargins,
    centering_2d,
    change_margin::{Adjustment, Lane, Margin, Param, RegFile, Target, score_margin},
    configure_mc::TrainingState,
    ddr3::ModeRegisters,
    io_comp::LaneComp,
    spd::Topology,
    testing_io::{Axis, Commands, IoTest, Pattern, Stepping, select_ranks},
    *,
};

const MAX_OPT_PARAMS: usize = 4;
const MAX_OPT_STEPS: usize = 28;
const OPT_LOOPS: u32 = 15;
const OPT_LOOPS_RDODT: u32 = 17;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    PerLane,
    PerChannel,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OptParam {
    WrDs,
    RdOdt,
    TxEq,
    RxBias,
    DimmOdt,
    DimmOdtWr,
}

#[derive(Clone, Copy)]
struct OptMargin {
    param: Param,
    limit: LimitParam,
    weight: u16,
}

struct OptConfig {
    opt: OptParam,
    chanmask: u8,
    rankmask: u8,
    margins: &'static [OptMargin],
    pattern: Pattern,
    start: i16,
    stop: i16,
    loops: u32,
    margin_weight: i32,
    guard_band: i32,
    scope: Scope,
    after_timing: Option<Param>,
}

fn comp_base(m: MchBar, opt: OptParam) -> Option<(i32, i32)> {
    match opt {
        OptParam::WrDs => Some((
            DDR_DATA_COMP_0::RCOMP_DRV_UP.read(m.read32(0x3a00)) as i32,
            0x3f,
        )),
        OptParam::RdOdt => Some((
            DDR_DATA_COMP_1::RCOMP_ODT_UP.read(m.read32(0x3a04)) as i32,
            0x3f,
        )),
        _ => None,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "matches hardware lane option write"
)]
fn apply_opt(
    m: MchBar,
    t: &Topology,
    s: &mut TrainingState,
    mrs: &mut ModeRegisters,
    opt: OptParam,
    ch: usize,
    byte: usize,
    rankmask: u8,
    value: i16,
    commit: bool,
) -> Result<(), Error> {
    match opt {
        OptParam::WrDs => LaneComp::Drive.apply(m, s, ch, byte, i32::from(value), commit),
        OptParam::RdOdt => LaneComp::Odt.apply(m, s, ch, byte, i32::from(value), commit),
        OptParam::TxEq | OptParam::RxBias | OptParam::DimmOdt | OptParam::DimmOdtWr => {
            let which = match opt {
                OptParam::TxEq => Adjustment::TxEq,
                OptParam::RxBias => Adjustment::RxBias,
                OptParam::DimmOdt => Adjustment::DimmOdt,
                OptParam::DimmOdtWr => Adjustment::DimmWriteOdt,
                _ => unreachable!(),
            };
            Lane {
                channel: ch,
                byte,
                rankmask,
            }
            .adjust(m, t, s, mrs, which, value, commit)?;
        }
    }
    Ok(())
}

fn setup_basic(
    m: MchBar,
    t: &Topology,
    step: Stepping,
    chanmask: u8,
    loops: u32,
) -> Result<(), Error> {
    IoTest {
        commands: Commands::WriteRead,
        cachelines: 128,
        loops,
        address: super::testing_io::Address {
            col: Axis {
                stop: 1023,
                inc: 1,
                ..Axis::default()
            },
            rank: Axis {
                rate: 32,
                inc: 1,
                ..Axis::default()
            },
            ..super::testing_io::Address::default()
        },
        stop_on_error: 0,
        wdb_start: 0,
        wdb_stop: 7,
        wdb_rate: 4,
        pattern: Pattern::Basic,
        en_cadb: false,
        wait: 0,
    }
    .setup(m, t, step, chanmask)
}

#[expect(
    clippy::too_many_arguments,
    reason = "explicit hardware training context"
)]
fn run_opt(
    m: MchBar,
    t: &Topology,
    step: Stepping,
    ult: bool,
    s: &mut TrainingState,
    mrs: &mut ModeRegisters,
    limits: &MarginLimits,
    margins: &mut EyeMargins,
    cfg: &OptConfig,
) -> Result<(), Error> {
    let mut start = cfg.start;
    let mut stop = cfg.stop;
    if let Some((base, max_val)) = comp_base(m, cfg.opt) {
        let lo = (3 - base) as i16;
        let hi = (max_val - 3 - base) as i16;
        start = start.max(lo);
        stop = stop.min(hi);
    }
    if start > stop {
        return Ok(());
    }
    let num_steps = ((stop - start + 1) as usize).min(MAX_OPT_STEPS);
    let lanes = usize::from(t.lanes);
    let units = if cfg.scope == Scope::PerLane {
        lanes
    } else {
        1
    };

    // Setup REUT before selecting ranks so SEQ_ADDR_WRAP reflects rank count.
    setup_basic(m, t, step, cfg.chanmask, cfg.loops)?;
    let mut chanmask = 0u8;
    for ch in 0..2 {
        let eligible = if cfg.chanmask & (1 << ch) != 0 && t.dpc[ch] != 0 {
            t.rankmap[ch] & cfg.rankmask
        } else {
            0
        };
        chanmask |= select_ranks(m, t, ch, eligible);
    }
    if chanmask == 0 {
        return Ok(());
    }
    let first_rank = (0..4).find(|&r| cfg.rankmask & (1 << r) != 0).unwrap_or(0);

    let mut scores = [[[[0u16; 9]; 2]; MAX_OPT_STEPS]; MAX_OPT_PARAMS];
    let mut upm_lim = [0u16; MAX_OPT_PARAMS];
    let mut pwr_lim = [0u16; MAX_OPT_PARAMS];

    for (p, om) in cfg.margins.iter().enumerate() {
        upm_lim[p] = limits.value(om.limit, LimitKind::Upm, t, ult, s.bdw);
        pwr_lim[p] = limits.value(om.limit, LimitKind::Power, t, ult, s.bdw);
        // Cap each BER sweep at min(max_step, PWR limit / 20) per MRC 0xfffbe63e.
        let pwr_cap = (pwr_lim[p] / 20).max(1) as u8;
        let max_mgn = om.param.max_step().min(pwr_cap);

        for step_idx in 0..num_steps {
            let off = start + step_idx as i16;
            for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
                let base_off = if matches!(cfg.opt, OptParam::DimmOdt) && t.dpc[ch] == 2 {
                    0x20
                } else {
                    0
                };
                let ranks = t.rankmap[ch] & cfg.rankmask;
                for b in 0..units {
                    apply_opt(m, t, s, mrs, cfg.opt, ch, b, ranks, base_off + off, false)?;
                }
            }
            measure_byte(
                m,
                t,
                s,
                chanmask,
                first_rank,
                None,
                om.param,
                cfg.pattern,
                true,
                max_mgn,
                margins,
            )?;
            for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
                if cfg.scope == Scope::PerChannel {
                    let min_sc = (0..lanes)
                        .map(|b| {
                            let [l, r] = margins[first_rank][ch][b];
                            score_margin(l, r, om.param).saturating_mul(om.weight)
                        })
                        .min()
                        .unwrap_or(0);
                    scores[p][step_idx][ch][0] = min_sc;
                } else {
                    for b in 0..lanes {
                        let [l, r] = margins[first_rank][ch][b];
                        scores[p][step_idx][ch][b] =
                            score_margin(l, r, om.param).saturating_mul(om.weight);
                    }
                }
            }
        }
    }

    let n_mgn = cfg.margins.len();
    let half_win = if cfg.opt == OptParam::RxBias {
        1usize
    } else {
        3usize
    };
    let is_discrete = matches!(cfg.opt, OptParam::DimmOdt | OptParam::DimmOdtWr);
    let smooth_ends = num_steps > 2 && n_mgn > 0 && !is_discrete;
    let cand_lo = usize::from(smooth_ends);
    let cand_hi = num_steps - usize::from(smooth_ends);

    for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
        let base_off = if matches!(cfg.opt, OptParam::DimmOdt) && t.dpc[ch] == 2 {
            0x20
        } else {
            0
        };
        let ranks = t.rankmap[ch] & cfg.rankmask;
        for b in 0..units {
            // Smooth continuous margin rows (window 3 for RxBias, 7 otherwise per 0xfffbeaa5).
            // Never smooth discrete ODT candidates, which have only 3-4 entries.
            let mut smoothed = [[0u32; MAX_OPT_STEPS]; MAX_OPT_PARAMS];
            let mut row_max = [1u32; MAX_OPT_PARAMS];
            for p in 0..n_mgn {
                let mut mx = 1u32;
                for step_idx in 0..num_steps {
                    let val = if !is_discrete && num_steps > 2 && half_win > 0 {
                        let lo = step_idx.saturating_sub(half_win);
                        let hi = (step_idx + half_win + 1).min(num_steps);
                        let sum: u32 = (lo..hi).map(|k| u32::from(scores[p][k][ch][b])).sum();
                        sum / (hi - lo) as u32
                    } else {
                        u32::from(scores[p][step_idx][ch][b])
                    };
                    smoothed[p][step_idx] = val;
                    if (cand_lo..cand_hi).contains(&step_idx) {
                        mx = mx.max(val);
                    }
                }
                row_max[p] = mx;
            }
            // Product-style score matching 0xfffbfa8e: min^n + sum(score_i * prod_{j!=i} max_j),
            // with a UPM-deficit penalty and linear tie-break when margin_weight < 100
            // (no per-step power model table is implemented here).
            let mut metrics = [0i64; MAX_OPT_STEPS];
            let mut best_metric = i64::MIN;
            let mut best_s = cand_lo;
            for step_idx in cand_lo..cand_hi {
                let mut min_score = u64::MAX;
                let mut upm_fail = 0i64;
                let mut prod_sum = 0u128;
                for (p, om) in cfg.margins.iter().enumerate() {
                    let sc = u64::from(smoothed[p][step_idx]);
                    min_score = min_score.min(sc);
                    let raw = sc / u64::from(om.weight.max(1));
                    let upm = u64::from(upm_lim[p]);
                    if raw < upm {
                        upm_fail = upm_fail.saturating_add((upm - raw) as i64);
                    }
                    let mut prod = u128::from(sc);
                    for (j, &mx) in row_max[..n_mgn].iter().enumerate() {
                        if j != p {
                            prod = prod.saturating_mul(u128::from(mx));
                        }
                    }
                    prod_sum = prod_sum.saturating_add(prod);
                }
                let mut min_pow = 1u128;
                for _ in 0..n_mgn {
                    min_pow = min_pow.saturating_mul(u128::from(min_score));
                }
                let total =
                    (min_pow.saturating_add(prod_sum) >> 16).min(i64::MAX as u128 / 2) as i64;
                let pwr_bias = if cfg.margin_weight < 100 {
                    ((num_steps - 1 - step_idx) as i64 * i64::from(100 - cfg.margin_weight))
                        / num_steps as i64
                } else {
                    0
                };
                let metric = if upm_fail > 0 {
                    -(upm_fail * 1_000_000) + total
                } else {
                    total + pwr_bias
                };
                metrics[step_idx] = metric;
                if metric > best_metric {
                    best_metric = metric;
                    best_s = step_idx;
                }
            }
            // Apply signed guard offset after selecting best_s, stepping back
            // toward best_s if the guarded point drops below 90% (0xfffbfa8e).
            if cfg.guard_band != 0 && best_metric > 0 {
                let mut cand = (best_s as i32 + cfg.guard_band)
                    .clamp(cand_lo as i32, cand_hi.saturating_sub(1) as i32)
                    as usize;
                let back: i32 = if cfg.guard_band > 0 { -1 } else { 1 };
                while cand != best_s {
                    if i128::from(metrics[cand]) * 100 >= i128::from(best_metric) * 90 {
                        best_s = cand;
                        break;
                    }
                    cand = (cand as i32 + back) as usize;
                }
            }
            let chosen = base_off + start + best_s as i16;
            apply_opt(m, t, s, mrs, cfg.opt, ch, b, ranks, chosen, true)?;
            fstart_log::debug!("OPT ch{} b{}: chosen={}", ch, b, chosen);
            if let Some(last) = cfg.margins.last() {
                let sc = scores[cfg.margins.len() - 1][best_s][ch][b] / last.weight;
                margins[first_rank][ch][b] = [sc / 2, sc / 2];
            }
        }
        Margin {
            param: Param::RdT,
            target: Target::All,
            rank: 0,
            regfile: RegFile::Current,
            commit: true,
        }
        .apply(m, t, s, 0)?;
    }

    if let Some(timing) = cfg.after_timing {
        centering_2d::time_centering(
            m, t, step, s, chanmask, timing, false, false, false, margins,
        )?;
    }
    Ok(())
}

/// Run the full DDR3 IO optimization sequence (`DIMMODT`, `WRDS`, `TXEQ`,
/// `RDODT`, `SCOMP`, `RXBIAS`, `RXEQ`). `DIMMRON` is LPDDR3-only and skipped.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit hardware training context"
)]
pub fn train_all(
    m: MchBar,
    t: &Topology,
    step: Stepping,
    ult: bool,
    s: &mut TrainingState,
    mrs: &mut ModeRegisters,
    limits: &MarginLimits,
    margins: &mut EyeMargins,
) -> Result<(), Error> {
    const M_RW: [OptMargin; 4] = [
        OptMargin {
            param: Param::RdV,
            limit: LimitParam::RdV,
            weight: 1,
        },
        OptMargin {
            param: Param::RdT,
            limit: LimitParam::RdT,
            weight: 2,
        },
        OptMargin {
            param: Param::WrV,
            limit: LimitParam::WrV,
            weight: 1,
        },
        OptMargin {
            param: Param::WrT,
            limit: LimitParam::WrT,
            weight: 2,
        },
    ];
    const M_WR: [OptMargin; 2] = [
        OptMargin {
            param: Param::WrV,
            limit: LimitParam::WrV,
            weight: 1,
        },
        OptMargin {
            param: Param::WrT,
            limit: LimitParam::WrT,
            weight: 2,
        },
    ];
    const M_RD: [OptMargin; 2] = [
        OptMargin {
            param: Param::RdV,
            limit: LimitParam::RdV,
            weight: 1,
        },
        OptMargin {
            param: Param::RdT,
            limit: LimitParam::RdT,
            weight: 2,
        },
    ];

    // DIMM ODT: 1DPC vs 2DPC decided per channel.
    for ch in t.channels() {
        let cmask = 1u8 << ch;
        if t.dpc[ch] == 2 {
            let odt = OptConfig {
                opt: OptParam::DimmOdt,
                chanmask: cmask,
                rankmask: 0xf,
                margins: &M_RW,
                pattern: Pattern::Basic,
                start: 1,
                stop: 4,
                loops: OPT_LOOPS,
                margin_weight: 100,
                guard_band: 0,
                scope: Scope::PerChannel,
                after_timing: None,
            };
            run_opt(m, t, step, ult, s, mrs, limits, margins, &odt)?;
            for rmask in [0x3u8, 0xcu8] {
                let odt_wr = OptConfig {
                    opt: OptParam::DimmOdtWr,
                    chanmask: cmask,
                    rankmask: rmask,
                    margins: &M_WR,
                    pattern: Pattern::Basic,
                    start: 1,
                    stop: 2,
                    loops: OPT_LOOPS,
                    margin_weight: 100,
                    guard_band: 0,
                    scope: Scope::PerChannel,
                    after_timing: None,
                };
                run_opt(m, t, step, ult, s, mrs, limits, margins, &odt_wr)?;
            }
        } else if ult {
            // Sweeps dynamic RTT_WR (0..=2) matching DIMMODTT (H:fffb5cbc,
            // B:fffd0a5f); DIMMODT1D (H:fffb5535) only runs opt 7 over 0..=2.
            let odt_wr = OptConfig {
                opt: OptParam::DimmOdtWr,
                chanmask: cmask,
                rankmask: 0xf,
                margins: &M_WR,
                pattern: Pattern::Basic,
                start: 0,
                stop: 2,
                loops: OPT_LOOPS,
                margin_weight: 100,
                guard_band: 0,
                scope: Scope::PerChannel,
                after_timing: None,
            };
            run_opt(m, t, step, ult, s, mrs, limits, margins, &odt_wr)?;
        } else {
            let odt_1dpc = OptConfig {
                opt: OptParam::DimmOdt,
                chanmask: cmask,
                rankmask: 0xf,
                margins: &M_WR,
                pattern: Pattern::Basic,
                start: 0,
                stop: 2,
                loops: OPT_LOOPS,
                margin_weight: 100,
                guard_band: 0,
                scope: Scope::PerChannel,
                after_timing: None,
            };
            run_opt(m, t, step, ult, s, mrs, limits, margins, &odt_1dpc)?;
        }
    }

    let all_ch = t.channels().fold(0u8, |acc, c| acc | (1 << c));
    // WRDS
    let wrds = OptConfig {
        opt: OptParam::WrDs,
        chanmask: all_ch,
        rankmask: 0xf,
        margins: &M_WR,
        pattern: Pattern::Basic,
        start: if s.bdw { -17 } else { -13 },
        stop: 10,
        loops: OPT_LOOPS,
        margin_weight: 80,
        guard_band: 1,
        scope: Scope::PerLane,
        after_timing: Some(Param::WrT),
    };
    run_opt(m, t, step, ult, s, mrs, limits, margins, &wrds)?;

    // TxEq (per populated rank, then WrT recenter)
    for r in 0..4 {
        if (t.rankmap[0] | t.rankmap[1]) & (1 << r) == 0 {
            continue;
        }
        let txeq = OptConfig {
            opt: OptParam::TxEq,
            chanmask: all_ch,
            rankmask: 1 << r,
            margins: &M_WR,
            pattern: Pattern::Basic,
            start: 0,
            stop: 11,
            loops: OPT_LOOPS,
            margin_weight: 100,
            guard_band: 2,
            scope: Scope::PerLane,
            after_timing: None,
        };
        run_opt(m, t, step, ult, s, mrs, limits, margins, &txeq)?;
    }
    centering_2d::time_centering(
        m,
        t,
        step,
        s,
        all_ch,
        Param::WrT,
        false,
        false,
        false,
        margins,
    )?;

    // RdOdt: matches H:fffb5b8c-b5c4c and B:fffcc8fb (ReadTurn pattern,
    // DQ_ODT_VREF divisor, and 16-code static leg term).
    let odt_base = DDR_DATA_COMP_1::RCOMP_ODT_UP.read(m.read32(0x3a04)) as i32;
    let raw_vref = DDR_COMP_CTL_0::DQ_ODT_VREF.read(s.comp_ctl[0]) as i32;
    let dq_odt_vref = if raw_vref & 0x10 != 0 {
        raw_vref - 32
    } else {
        raw_vref
    };
    let static_leg = i32::from(DDR_COMP_CTL_0::DISABLE_ODT_STATIC.read(s.comp_ctl[0]) == 0) * 16;
    let odt_scale = if ult { 100 } else { 50 };
    let odt_div_lo = if ult { 230 } else { 180 };
    let odt_div_hi = if s.bdw { 30 } else { 80 };
    let vref_div = (dq_odt_vref + 48).max(1);
    let num = (odt_scale * 96 / vref_div - odt_scale) * (odt_base + static_leg);
    let rd_start = (num / odt_div_lo - static_leg - odt_base).clamp(-16, 15) as i16;
    let rd_stop = (num / odt_div_hi - static_leg - odt_base)
        .clamp(-16, 15)
        .min(i32::from(rd_start) + 23) as i16;
    let rdodt = OptConfig {
        opt: OptParam::RdOdt,
        chanmask: all_ch,
        rankmask: 0xf,
        margins: &M_RD,
        pattern: Pattern::ReadTurn,
        start: rd_start,
        stop: rd_stop,
        loops: OPT_LOOPS_RDODT,
        margin_weight: 80,
        guard_band: 0,
        scope: Scope::PerLane,
        after_timing: Some(Param::RdT),
    };
    run_opt(m, t, step, ult, s, mrs, limits, margins, &rdodt)?;

    // SComp (+59) and RxEq (+3f) are off by default in shipped HSW/BDW MRC policy.
    let rxbias = OptConfig {
        opt: OptParam::RxBias,
        chanmask: all_ch,
        rankmask: 0xf,
        margins: &M_RD,
        pattern: Pattern::Basic,
        start: 0,
        stop: 7,
        loops: OPT_LOOPS,
        margin_weight: 80,
        guard_band: 0,
        scope: Scope::PerLane,
        after_timing: Some(Param::RdT),
    };
    run_opt(m, t, step, ult, s, mrs, limits, margins, &rxbias)?;
    Ok(())
}
