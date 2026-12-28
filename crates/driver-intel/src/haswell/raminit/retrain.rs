//! Retrain Margin Check (`RMC`) and Rank Margin Tool (`RMT`).

use super::{
    ber_margin::{LimitKind, LimitParam, MarginLimits, measure_channel},
    centering::EyeMargins,
    change_margin::Param,
    configure_mc::TrainingState,
    ddr3::{self, ModeRegisters, ResetPin},
    spd::Topology,
    testing_io::{IoTest, Pattern, Profile, Stepping, select_ranks},
    *,
};

/// Check per-rank channel margins against `LimitKind::Retrain`. On failure,
/// raises UPM/PWR limits for the failing direction (read/write) by 4 ticks
/// and returns `Ok(false)` to request a bounded retrain.
pub fn margin_check(
    m: MchBar,
    t: &Topology,
    step: Stepping,
    ult: bool,
    s: &mut TrainingState,
    limits: &mut MarginLimits,
    out: [&mut EyeMargins; 4],
) -> Result<bool, Error> {
    const TESTS: [(Param, LimitParam, Pattern); 4] = [
        (Param::RdT, LimitParam::RdT, Pattern::ReadTurn),
        (Param::WrT, LimitParam::WrT, Pattern::ReadTurn),
        (Param::RdV, LimitParam::RdV, Pattern::Basic),
        (Param::WrV, LimitParam::WrV, Pattern::Basic),
    ];
    IoTest {
        loops: 17,
        ..Profile::Basic.io_test()
    }
    .setup(m, t, step, t.channel_mask())?;
    for r in 0..4 {
        let mut chanmask = 0u8;
        for ch in 0..2 {
            let want = if t.rankmap[ch] & (1 << r) != 0 {
                1 << r
            } else {
                0
            };
            chanmask |= select_ranks(m, t, ch, want);
        }
        if chanmask == 0 {
            continue;
        }
        for (i, &(mp, _, pat)) in TESTS.iter().enumerate() {
            measure_channel(
                m,
                t,
                s,
                None,
                chanmask,
                r,
                mp,
                pat,
                true,
                mp.max_step(),
                &mut *out[i],
            )?;
        }
    }

    let mut retrain_rd = false;
    let mut retrain_wr = false;
    for ch in t.channels() {
        for r in t.populated_ranks(ch) {
            for (i, &(mp, lp, _)) in TESTS.iter().enumerate() {
                let lim = limits.value(lp, LimitKind::Retrain, t, ult, s.bdw) / 10;
                let [l, hi] = out[i][r][ch][0];
                if l / 10 <= lim || hi / 10 <= lim {
                    if matches!(mp, Param::RdT | Param::RdV) {
                        retrain_rd = true;
                    } else {
                        retrain_wr = true;
                    }
                }
            }
        }
    }
    if !retrain_rd && !retrain_wr {
        return Ok(true);
    }
    for &(_, lp, _) in &TESTS {
        let is_rd = matches!(lp, LimitParam::RdT | LimitParam::RdV);
        if (is_rd && !retrain_rd) || (!is_rd && !retrain_wr) {
            continue;
        }
        limits.raise(lp, LimitKind::Upm);
        limits.raise(lp, LimitKind::Power);
    }
    fstart_log::warn!("Haswell RMC: margin limit check failed; requesting retrain");
    Ok(false)
}

/// Diagnostic Rank Margin Tool (`RMT`). Uses `Param::RcvEna` (not `RcvEnaX`)
/// so trained receive-enable latency is restored cleanly across all lanes.
pub fn rank_margin_tool(
    m: MchBar,
    t: &Topology,
    step: Stepping,
    s: &mut TrainingState,
    mrs: &ModeRegisters,
    pin: &mut ResetPin<'_>,
    margins: &mut EyeMargins,
) -> Result<(), Error> {
    const PARAMS: [Param; 5] = [
        Param::RcvEna,
        Param::RdT,
        Param::WrT,
        Param::RdV,
        Param::WrV,
    ];
    for r in 0..4 {
        Profile::Basic.setup(m, t, step)?;
        let mut chanmask = 0u8;
        for ch in 0..2 {
            let want = if t.rankmap[ch] & (1 << r) != 0 {
                1 << r
            } else {
                0
            };
            chanmask |= select_ranks(m, t, ch, want);
        }
        if chanmask == 0 {
            continue;
        }
        for &mp in &PARAMS {
            measure_channel(
                m,
                t,
                s,
                None,
                chanmask,
                r,
                mp,
                Pattern::Basic,
                true,
                mp.max_step(),
                margins,
            )?;
            for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
                let [l, hi] = margins[r][ch][0];
                fstart_log::debug!("RMT ch{} r{}: -{} / +{}", ch, r, l / 10, hi / 10);
            }
        }
        Profile::Cadb.setup(m, t, step)?;
        for ch in 0..2 {
            let want = if chanmask & (1 << ch) != 0 { 1 << r } else { 0 };
            let _ = select_ranks(m, t, ch, want);
        }
        measure_channel(
            m,
            t,
            s,
            Some((mrs, pin)),
            chanmask,
            r,
            Param::CmdV,
            Pattern::Cadb,
            false,
            Param::CmdV.max_step(),
            margins,
        )?;
        ddr3::sync_io(m)?;
        let failed = ddr3::reset_and_program(m, t, mrs, true, pin)?;
        if failed & chanmask != 0 {
            return Err(Error::Reut);
        }
        for ch in 0..2 {
            m.write8(mc(0x4198, ch), 0);
        }
    }
    Ok(())
}
