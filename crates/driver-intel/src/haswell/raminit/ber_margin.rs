//! BER margin measurement library (byte, per-bit, and channel sweeps).
//! Uses 16-bit lane masks so ECC lane 8 terminates cleanly and rejects
//! unmeasured edges instead of returning sentinel values.

use super::{
    centering::EyeMargins,
    change_margin::{Margin, Param, RegFile, Target},
    configure_mc::TrainingState,
    ddr3::{self, ModeRegisters, ResetPin},
    spd::Topology,
    testing_io::Pattern,
    *,
};

const BER_LOG_TARGET: u32 = 7; // 10 * log8(4)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitKind {
    Upm = 0,
    Power = 1,
    Retrain = 2,
}

/// Exhaustive set of DDR3 data margin parameters with UPM/PWR/retrain limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitParam {
    RdT = 0,
    WrT = 1,
    RdV = 2,
    WrV = 3,
}
impl LimitParam {
    pub const fn param(self) -> Param {
        match self {
            Self::RdT => Param::RdT,
            Self::WrT => Param::WrT,
            Self::RdV => Param::RdV,
            Self::WrV => Param::WrV,
        }
    }
}

/// Per-parameter `[UPM, PWR, Retrain]` limits in tenths of a sweep tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarginLimits {
    values: [[u16; 3]; 4],
}

impl Default for MarginLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl MarginLimits {
    /// Initial DDR3 data limits matching Haswell (`0xfffcbee8`) and Broadwell
    /// (`0xfffd3528`) reference MRC tables.
    pub const DEFAULT: Self = Self {
        values: [
            [240, 320, 90],  // RdT
            [220, 280, 90],  // WrT
            [400, 520, 160], // RdV
            [400, 520, 160], // WrV
        ],
    };

    pub fn value(
        &self,
        param: LimitParam,
        kind: LimitKind,
        t: &Topology,
        ult: bool,
        _bdw: bool,
    ) -> u16 {
        let mut lim = self.values[param as usize][kind as usize];
        // ULT DDR3L with raw card F gets +20 ticks on WrV UPM/PWR.
        if ult && param == LimitParam::WrV && kind != LimitKind::Retrain && has_raw_card_f(t) {
            lim = lim.saturating_add(200);
        }
        lim
    }

    pub fn raise(&mut self, param: LimitParam, kind: LimitKind) -> u16 {
        let slot = &mut self.values[param as usize][kind as usize];
        *slot = slot.saturating_add(40);
        *slot
    }
}

fn has_raw_card_f(t: &Topology) -> bool {
    t.dimms().any(|d| d.raw_card == 5)
}

/// Integer approximation of `10 * log8(value)` (18-entry table matching
/// Broadwell `0xfffd3988` and `skylake::ber_margin::ber_log8`).
pub fn hsw_log8(mut value: u32) -> u8 {
    const MANTISSA: [u8; 18] = [0, 0, 1, 2, 3, 4, 5, 6, 7, 7, 8, 8, 9, 9, 9, 10, 10, 10];
    let mut exp = 0u32;
    let mut idx = value.saturating_mul(2);
    while value > 8 {
        idx = value >> 2;
        value >>= 3;
        exp += 10;
    }
    (exp + u32::from(MANTISSA[idx as usize])).min(u8::MAX as u32) as u8
}

/// Extrapolate the margin point (x10 ticks) where BER crosses `target_log`,
/// matching Haswell `0xfffc8bf1` and `skylake::ber_margin::ber_interpolate_vref`.
pub fn interpolate_vref(last_pass: u8, err_lo: u8, err_hi: u8, target_log: u32) -> u16 {
    let pass = u16::from(last_pass);
    if err_hi <= err_lo {
        return (pass + 1) * 10;
    }
    let diff = u32::from(err_hi - err_lo);
    if u32::from(err_hi) < target_log {
        pass * 10 + 20 + 10.min((10 * (target_log - u32::from(err_hi))) / diff) as u16
    } else if u32::from(err_lo) <= target_log {
        pass * 10 + 10 + ((10 * (target_log - u32::from(err_lo))) / diff) as u16
    } else {
        pass * 10 + ((10 * target_log) / diff.max(u32::from(err_lo))) as u16
    }
}

/// Remaining physical offset step count in `sign` (`0` = negative, `1` = positive)
/// before `change_margin` clamps WrV/CmdV (`[-54, 54]`) or RdT DQS PI.
fn effective_max(
    t: &Topology,
    s: &TrainingState,
    param: Param,
    (ch, byte): (usize, usize),
    rank_in: Option<usize>,
    sign: usize,
    max_in: u8,
) -> u8 {
    match param {
        Param::WrV | Param::CmdV => {
            let circuit = if param == Param::CmdV { 2 } else { ch };
            let cur = s.vref[circuit];
            let rem = if sign == 0 { 54 + cur } else { 54 - cur };
            max_in.min(rem.max(0) as u8)
        }
        Param::RdT => {
            let mut lim = max_in;
            let ranks = t
                .populated_ranks(ch)
                .filter(|&r| rank_in.is_none_or(|want| r == want));
            for r in ranks {
                let word = s.rx[ch][r][byte];
                let mut p = DDR_DATA_RX_TRAIN_RANK::DQS_P.read(word) as u8;
                let mut n = DDR_DATA_RX_TRAIN_RANK::DQS_N.read(word) as u8;
                if sign != 0 {
                    p = 63u8.saturating_sub(p);
                    n = 63u8.saturating_sub(n);
                }
                lim = lim.min(p).min(n);
            }
            lim
        }
        _ => max_in,
    }
}

fn reut_errors(m: MchBar, ch: usize, byte: usize) -> u32 {
    m.read32(mc(0x4114 + 4 * byte as u32, ch)) & 0x7f_ffff
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EdgeOutcome {
    Measured,
    AtBound,
    FailAtZero,
}

/// Per-lane margin search retaining recorded failing samples so a failing
/// seed is never discarded or misattributed when reversing direction.
#[derive(Clone, Copy)]
struct Walk {
    active: bool,
    done: bool,
    max: u8,
    cur: u8,
    best_pass: Option<u8>,
    adj_pass: bool,
    /// Two lowest failing `(position, log8_count)` strictly above `best_pass`.
    fails: [Option<(u8, u8)>; 2],
    last_pass: u8,
    errors: [u8; 2],
    outcome: EdgeOutcome,
}

impl Walk {
    fn new(active: bool) -> Self {
        Self {
            active,
            done: !active,
            max: 0,
            cur: 0,
            best_pass: None,
            adj_pass: false,
            fails: [None; 2],
            last_pass: 0x7f,
            errors: [0; 2],
            outcome: EdgeOutcome::FailAtZero,
        }
    }

    fn init(&mut self, seed: u8, max: u8) {
        self.max = max;
        self.cur = seed.min(max);
        self.best_pass = None;
        self.adj_pass = false;
        self.fails = [None; 2];
        self.last_pass = 0x7f;
        self.errors = [0; 2];
        self.outcome = EdgeOutcome::FailAtZero;
        self.done = !self.active;
    }

    fn keep_fail(&mut self, pos: u8, log: u8) {
        if let Some(bp) = self.best_pass
            && pos <= bp
        {
            return;
        }
        let sample = (pos, log);
        if self.fails.iter().any(|f| f.is_some_and(|(p, _)| p == pos)) {
            return;
        }
        match (self.fails[0], self.fails[1]) {
            (None, _) => self.fails[0] = Some(sample),
            (Some(f0), _) if pos < f0.0 => {
                self.fails[1] = Some(f0);
                self.fails[0] = Some(sample);
            }
            (Some(_), None) => self.fails[1] = Some(sample),
            (Some(_), Some(f1)) if pos < f1.0 => self.fails[1] = Some(sample),
            _ => {}
        }
    }

    fn record(&mut self, pos: u8, err_count: u32) {
        if self.done {
            return;
        }
        if err_count == 0 {
            let prev = self.best_pass;
            match prev {
                None => {
                    self.best_pass = Some(pos);
                    self.adj_pass = pos == 0;
                    self.last_pass = pos;
                }
                Some(bp) if pos > bp => {
                    self.adj_pass = pos == bp + 1;
                    self.best_pass = Some(pos);
                    self.last_pass = pos;
                    // Drop failures at or below the new passing position.
                    let kept: [Option<(u8, u8)>; 2] =
                        self.fails.map(|f| f.filter(|&(p, _)| p > pos));
                    self.fails = match kept {
                        [None, f1] => [f1, None],
                        other => other,
                    };
                }
                Some(bp) if pos + 1 == bp => {
                    self.adj_pass = true;
                }
                _ => {}
            }
            if self.adj_pass && self.best_pass == Some(self.max) {
                self.finish_at_bound();
                return;
            }
        } else {
            let log = hsw_log8(err_count);
            if pos == 0 {
                self.last_pass = 0;
                self.errors = [log, log];
                self.outcome = EdgeOutcome::FailAtZero;
                self.done = true;
                return;
            }
            if let Some(bp) = self.best_pass
                && pos + 1 == bp
            {
                // Transient noise inside the pass region; keep searching inward.
                self.best_pass = None;
                self.adj_pass = false;
            }
            self.keep_fail(pos, log);
        }

        if let Some(next) = self.next_probe() {
            self.cur = next;
        } else {
            self.finish_from_fails();
        }
    }

    fn next_probe(&self) -> Option<u8> {
        let Some(bp) = self.best_pass else {
            return self.cur.checked_sub(1);
        };
        if !self.adj_pass {
            return bp.checked_sub(1);
        }
        if bp >= self.max {
            return None;
        }
        let p1 = bp + 1;
        if !self.has_fail_at(p1) {
            return Some(p1);
        }
        if p1 >= self.max {
            return None;
        }
        let p2 = p1 + 1;
        if !self.has_fail_at(p2) {
            return Some(p2);
        }
        None
    }

    fn has_fail_at(&self, pos: u8) -> bool {
        self.fails.iter().any(|f| f.is_some_and(|(p, _)| p == pos))
    }

    fn finish_at_bound(&mut self) {
        self.last_pass = self.max;
        self.errors = [0, 0];
        self.outcome = EdgeOutcome::AtBound;
        self.done = true;
    }

    fn finish_from_fails(&mut self) {
        if let Some(bp) = self.best_pass {
            self.last_pass = bp;
            self.errors = [
                self.fails[0].map_or(0, |(_, l)| l),
                self.fails[1].map_or_else(|| self.fails[0].map_or(0, |(_, l)| l), |(_, l)| l),
            ];
            self.outcome = EdgeOutcome::Measured;
        } else {
            self.last_pass = 0;
            self.outcome = EdgeOutcome::FailAtZero;
        }
        self.done = true;
    }

    fn result(self, en_ber: bool) -> u16 {
        let cap = u16::from(self.max) * 10;
        match self.outcome {
            EdgeOutcome::FailAtZero => 0,
            EdgeOutcome::AtBound => cap,
            EdgeOutcome::Measured if en_ber => interpolate_vref(
                self.last_pass,
                self.errors[0],
                self.errors[1],
                BER_LOG_TARGET,
            )
            .min(cap),
            EdgeOutcome::Measured => u16::from(self.last_pass) * 10,
        }
    }
}

/// Step a shared multi-channel/multi-lane cursor using only unfinished walks.
fn next_shared_cursor(cur: u8, max: u8, need_inward: bool) -> Option<u8> {
    let next = if need_inward {
        cur.saturating_sub(1)
    } else {
        cur.saturating_add(1).min(max)
    };
    (next != cur).then_some(next)
}

fn configure_err_counters(m: MchBar, t: &Topology, chanmask: u8, per_byte: bool) {
    use REUT_ERR_COUNTER_CTL as c;
    let lanes = if per_byte { usize::from(t.lanes) } else { 1 };
    for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
        for b in 0..lanes {
            let val = if per_byte {
                (c::COUNTER_CONTROL::ByteGroup + c::COUNTER_POINTER.val(b as u32)).value
            } else {
                0
            };
            m.write32(mc(0x40f0 + 4 * b as u32, ch), val);
        }
    }
}

fn clear_err_counters(m: MchBar, t: &Topology, chanmask: u8, per_byte: bool) {
    let lanes = if per_byte { usize::from(t.lanes) } else { 1 };
    for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
        for b in 0..lanes {
            m.write32(mc(0x40f0 + 4 * b as u32, ch), 0);
        }
    }
}

#[expect(clippy::too_many_arguments, reason = "matches hardware byte BER sweep")]
pub fn measure_byte(
    m: MchBar,
    t: &Topology,
    s: &mut TrainingState,
    chanmask: u8,
    rank: usize,
    rank_rx: Option<usize>,
    param: Param,
    pattern: Pattern,
    en_ber: bool,
    max_margin: u8,
    out: &mut EyeMargins,
) -> Result<(), Error> {
    let per_ch_probe = param == Param::WrV;
    let lanes = usize::from(t.lanes);
    configure_err_counters(m, t, chanmask, true);

    for sign in 0..2usize {
        let r_sign = if sign == 0 { -1i32 } else { 1i32 };
        let mut walks = [
            [Walk::new(chanmask & 1 != 0); 9],
            [Walk::new(chanmask & 2 != 0); 9],
        ];
        let mut ch_cur = [0u8; 2];
        let mut ch_max = [max_margin; 2];
        for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
            let mut min_seed = max_margin;
            let mut min_lim = max_margin;
            for b in 0..lanes {
                let lim = effective_max(t, s, param, (ch, b), rank_rx, sign, max_margin);
                let seed = (out[rank][ch][b][sign] / 10).min(u16::from(lim)) as u8;
                min_seed = min_seed.min(seed);
                min_lim = min_lim.min(lim);
                walks[ch][b].init(seed, lim);
                out[rank][ch][b][sign] = u16::from(seed);
            }
            if per_ch_probe {
                ch_cur[ch] = min_seed;
                ch_max[ch] = min_lim;
                for b in 0..lanes {
                    walks[ch][b].init(min_seed, min_lim);
                    out[rank][ch][b][sign] = u16::from(min_seed);
                }
            }
        }
        let max_iters = u32::from(max_margin) * 2 + 16;
        for _ in 0..max_iters {
            m.write32(0x4800, REUT_SEQ_CTL::CLEAR_ERRORS::SET.value);
            for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
                if per_ch_probe {
                    if walks[ch][..lanes].iter().all(|w| w.done) {
                        continue;
                    }
                    let v0 = r_sign * i32::from(ch_cur[ch]);
                    Margin {
                        param,
                        target: Target::Lane(ch, 0),
                        rank,
                        regfile: RegFile::Start,
                        commit: false,
                    }
                    .apply(m, t, s, v0)?;
                } else {
                    for b in 0..lanes {
                        if walks[ch][b].done {
                            continue;
                        }
                        let v0 = r_sign * i32::from(walks[ch][b].cur);
                        Margin {
                            param,
                            target: Target::Lane(ch, b),
                            rank,
                            regfile: RegFile::Start,
                            commit: false,
                        }
                        .apply(m, t, s, v0)?;
                    }
                }
            }
            pattern.run(m, chanmask, true)?;

            let mut all_done = true;
            for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
                if per_ch_probe {
                    let cur = ch_cur[ch];
                    let mut need_inward = false;
                    let mut any_open = false;
                    for b in 0..lanes {
                        if walks[ch][b].done {
                            continue;
                        }
                        let err = reut_errors(m, ch, b);
                        walks[ch][b].record(cur, err);
                        if !walks[ch][b].done {
                            any_open = true;
                            if !(walks[ch][b].adj_pass && walks[ch][b].best_pass.is_some()) {
                                need_inward = true;
                            }
                        }
                    }
                    if any_open {
                        let next = if need_inward {
                            cur.saturating_sub(1)
                        } else {
                            cur.saturating_add(1).min(ch_max[ch])
                        };
                        if next == cur {
                            for w in &mut walks[ch][..lanes] {
                                if !w.done {
                                    w.finish_from_fails();
                                }
                            }
                        } else {
                            ch_cur[ch] = next;
                            all_done = false;
                        }
                    }
                } else {
                    for b in 0..lanes {
                        if walks[ch][b].done {
                            continue;
                        }
                        let err = reut_errors(m, ch, b);
                        let cur = walks[ch][b].cur;
                        walks[ch][b].record(cur, err);
                        if !walks[ch][b].done {
                            all_done = false;
                        }
                    }
                }
            }
            if all_done {
                break;
            }
        }
        for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
            for b in 0..lanes {
                out[rank][ch][b][sign] = walks[ch][b].result(en_ber);
            }
        }
    }

    Margin {
        param,
        target: Target::All,
        rank: 0,
        regfile: RegFile::Current,
        commit: false,
    }
    .apply(m, t, s, 0)?;
    clear_err_counters(m, t, chanmask, true);
    Ok(())
}

#[expect(clippy::too_many_arguments, reason = "matches hardware sweep inputs")]
pub fn measure_channel(
    m: MchBar,
    t: &Topology,
    s: &mut TrainingState,
    mrs: Option<(&ModeRegisters, &mut ResetPin<'_>)>,
    chanmask: u8,
    rank: usize,
    param: Param,
    pattern: Pattern,
    en_ber: bool,
    max_margin: u8,
    out: &mut EyeMargins,
) -> Result<(), Error> {
    let per_ch = matches!(param, Param::WrV | Param::CmdV);
    let per_mc = param == Param::CmdV && chanmask >= 0x3;
    let lanes = usize::from(t.lanes);
    configure_err_counters(m, t, chanmask, false);
    let mut mrs = mrs;

    for sign in 0..2usize {
        let r_sign = if sign == 0 { -1i32 } else { 1i32 };
        let mut walks = [Walk::new(chanmask & 1 != 0), Walk::new(chanmask & 2 != 0)];
        let mut shared_seed = max_margin;
        let mut shared_lim = max_margin;
        for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
            let lim = (0..lanes)
                .map(|b| effective_max(t, s, param, (ch, b), Some(rank), sign, max_margin))
                .min()
                .unwrap_or(max_margin);
            let seed = (out[rank][ch][0][sign] / 10).min(u16::from(lim)) as u8;
            shared_seed = shared_seed.min(seed);
            shared_lim = shared_lim.min(lim);
            walks[ch].init(seed, lim);
        }
        if per_mc {
            for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
                walks[ch].init(shared_seed, shared_lim);
            }
        }
        let mut shared_cur = shared_seed;
        let max_iters = u32::from(max_margin) * 2 + 16;
        for _ in 0..max_iters {
            m.write32(0x4800, REUT_SEQ_CTL::CLEAR_ERRORS::SET.value);
            let mut jedec_fail = 0u8;
            for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
                let pos = if per_mc { shared_cur } else { walks[ch].cur };
                let v0 = r_sign * i32::from(pos);
                let count = if per_ch { 1 } else { lanes };
                for b in 0..count {
                    Margin {
                        param,
                        target: Target::Lane(ch, b),
                        rank,
                        regfile: RegFile::Start,
                        commit: false,
                    }
                    .apply(m, t, s, v0)?;
                }
                if param == Param::CmdV
                    && let Some((regs, pin)) = mrs.as_mut()
                {
                    ddr3::sync_io(m)?;
                    jedec_fail |= ddr3::reset_and_program(m, t, regs, true, pin)?;
                }
                if per_mc {
                    break;
                }
            }
            let active = chanmask & !jedec_fail;
            let mut saved_sel = [(0u32, 0u64, 0u64); 2];
            if jedec_fail != 0 {
                for ch in 0..2 {
                    if jedec_fail & (1 << ch) != 0 {
                        saved_sel[ch] = (
                            m.read32(0x4930 + 4 * ch as u32),
                            super::reut::read_qword(m, 0x48e8 + 8 * ch as u32),
                            super::reut::read_qword(m, 0x48a8 + 8 * ch as u32),
                        );
                        let _ = super::testing_io::select_ranks(m, t, ch, 0);
                    }
                }
            }
            let _ch_err = if active != 0 {
                pattern.run(m, active, true)? | jedec_fail
            } else {
                jedec_fail
            };
            if jedec_fail != 0 {
                for ch in 0..2 {
                    if jedec_fail & (1 << ch) != 0 {
                        let (l2p, wrap, cfg) = saved_sel[ch];
                        m.write32(0x4930 + 4 * ch as u32, l2p);
                        super::reut::write_qword(m, 0x48e8 + 8 * ch as u32, wrap);
                        super::reut::write_qword(m, 0x48a8 + 8 * ch as u32, cfg);
                    }
                }
            }
            for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
                if walks[ch].done {
                    continue;
                }
                let err = if jedec_fail & (1 << ch) != 0 {
                    1
                } else {
                    reut_errors(m, ch, 0)
                };
                let cur = if per_mc { shared_cur } else { walks[ch].cur };
                walks[ch].record(cur, err);
            }
            if per_mc {
                let both_done = t
                    .channels()
                    .filter(|&c| chanmask & (1 << c) != 0)
                    .all(|c| walks[c].done);
                if both_done {
                    break;
                }
                let need_inward = t
                    .channels()
                    .filter(|&c| chanmask & (1 << c) != 0 && !walks[c].done)
                    .any(|c| !(walks[c].adj_pass && walks[c].best_pass.is_some()));
                if let Some(next) = next_shared_cursor(shared_cur, shared_lim, need_inward) {
                    shared_cur = next;
                } else {
                    for w in &mut walks {
                        if !w.done {
                            w.finish_from_fails();
                        }
                    }
                    break;
                }
            } else if t
                .channels()
                .filter(|&c| chanmask & (1 << c) != 0)
                .all(|c| walks[c].done)
            {
                break;
            }
        }
        for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
            out[rank][ch][0][sign] = walks[ch].result(en_ber);
        }
    }

    Margin {
        param,
        target: Target::All,
        rank: 0,
        regfile: RegFile::Current,
        commit: false,
    }
    .apply(m, t, s, 0)?;
    if param == Param::CmdV
        && let Some((regs, pin)) = mrs.as_mut()
    {
        ddr3::sync_io(m)?;
        let failed = ddr3::reset_and_program(m, t, regs, true, pin)?;
        if failed & chanmask != 0 {
            return Err(Error::Reut);
        }
    }
    clear_err_counters(m, t, chanmask, false);
    Ok(())
}

/// Measure per-bit margins (`RdTBit`, `WrTBit`, `RdVBit`) starting from the
/// averaged byte eye. Returns `[ch][byte][bit][sign]` in 0..=15.
#[expect(clippy::too_many_arguments, reason = "matches hardware per-bit sweep")]
pub fn measure_bit(
    m: MchBar,
    t: &Topology,
    s: &mut TrainingState,
    chanmask: u8,
    rank: usize,
    param: Param,
    pattern: Pattern,
    byte_eye: &[[[u16; 2]; 9]; 2],
    max_margin: u8,
    out: &mut [[[[u8; 2]; 8]; 9]; 2],
) -> Result<(), Error> {
    let pbyte = match param {
        Param::RdTBit => Param::RdT,
        Param::WrTBit => Param::WrT,
        Param::RdVBit => Param::RdV,
        _ => return Err(Error::UnsupportedMemory),
    };
    let lanes = usize::from(t.lanes);
    for sign in 0..2usize {
        let r_sign = if sign == 0 { -1i32 } else { 1i32 };
        let mut cur = [[[8u8; 8]; 9]; 2];
        let mut one_pass = [[0u8; 9]; 2];
        let mut one_fail = [[0u8; 9]; 2];

        for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
            for b in 0..lanes {
                let ab = (byte_eye[ch][b][0] + byte_eye[ch][b][1]) / 20;
                let base =
                    i32::from(ab.saturating_sub(2)) + if param == Param::RdVBit { 4 } else { 0 };
                Margin {
                    param: pbyte,
                    target: Target::Lane(ch, b),
                    rank,
                    regfile: RegFile::Start,
                    commit: false,
                }
                .apply(m, t, s, r_sign * base)?;
                for bit in 0..8 {
                    cur[ch][b][bit] = out[ch][b][bit][sign].min(max_margin);
                }
            }
        }

        let max_iters = u32::from(max_margin) * 2 + 4;
        for _ in 0..max_iters {
            m.write32(0x4800, REUT_SEQ_CTL::CLEAR_ERRORS::SET.value);
            let mut all_done = true;
            for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
                for b in 0..lanes {
                    if one_pass[ch][b] == 0xff && one_fail[ch][b] == 0xff {
                        continue;
                    }
                    all_done = false;
                    let packed = cur[ch][b]
                        .iter()
                        .enumerate()
                        .fold(0u32, |w, (bit, &v)| w | u32::from(v & 0xf) << (4 * bit));
                    Margin {
                        param,
                        target: Target::Lane(ch, b),
                        rank,
                        regfile: RegFile::Start,
                        commit: false,
                    }
                    .apply(m, t, s, packed as i32)?;
                }
            }
            if all_done {
                break;
            }
            pattern.run(m, chanmask, true)?;
            for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
                let errs = reut::bitlane_errors(m, ch);
                for b in 0..lanes {
                    if one_pass[ch][b] == 0xff && one_fail[ch][b] == 0xff {
                        continue;
                    }
                    for bit in 0..8 {
                        let mask = 1u8 << bit;
                        let fail = errs[b] & mask != 0;
                        let flip = (param != Param::RdTBit) == (sign == 0);
                        if fail {
                            one_fail[ch][b] |= mask;
                            if one_pass[ch][b] & mask == 0 {
                                cur[ch][b][bit] = if flip {
                                    cur[ch][b][bit].saturating_add(1).min(max_margin)
                                } else {
                                    cur[ch][b][bit].saturating_sub(1)
                                };
                                out[ch][b][bit][sign] = cur[ch][b][bit];
                            }
                        } else {
                            one_pass[ch][b] |= mask;
                            out[ch][b][bit][sign] = cur[ch][b][bit];
                            if one_fail[ch][b] & mask == 0 {
                                cur[ch][b][bit] = if flip {
                                    cur[ch][b][bit].saturating_sub(1)
                                } else {
                                    cur[ch][b][bit].saturating_add(1).min(max_margin)
                                };
                            }
                        }
                    }
                }
            }
        }
        // Restore the temporary byte timing/voltage offset before next sign.
        Margin {
            param: pbyte,
            target: Target::All,
            rank,
            regfile: RegFile::Current,
            commit: false,
        }
        .apply(m, t, s, 0)?;
    }
    Margin {
        param,
        target: Target::All,
        rank,
        regfile: RegFile::Current,
        commit: false,
    }
    .apply(m, t, s, 0x8888_8888u32 as i32)?;
    Ok(())
}

/// Collapse rank margins into the channel minimum stored in `out[0][ch][0]`.
pub fn channel_min(t: &Topology, out: &mut EyeMargins) {
    let lanes = usize::from(t.lanes);
    for ch in t.channels() {
        let mut left = u16::MAX;
        let mut right = u16::MAX;
        for r in t.populated_ranks(ch) {
            for b in 0..lanes {
                left = left.min(out[r][ch][b][0]);
                right = right.min(out[r][ch][b][1]);
            }
        }
        out[0][ch][0] = [
            if left == u16::MAX { 0 } else { left },
            if right == u16::MAX { 0 } else { right },
        ];
    }
}

/// Collapse rank margins per byte into `out[0][ch][byte]`.
pub fn byte_min(t: &Topology, out: &mut EyeMargins) {
    let lanes = usize::from(t.lanes);
    for ch in t.channels() {
        for b in 0..lanes {
            let mut left = u16::MAX;
            let mut right = u16::MAX;
            for r in t.populated_ranks(ch) {
                left = left.min(out[r][ch][b][0]);
                right = right.min(out[r][ch][b][1]);
            }
            out[0][ch][b] = [
                if left == u16::MAX { 0 } else { left },
                if right == u16::MAX { 0 } else { right },
            ];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log8_and_interpolate_match_mrc() {
        assert_eq!(hsw_log8(0), 0);
        assert_eq!(hsw_log8(1), 1);
        assert_eq!(hsw_log8(4), 7);
        assert_eq!(hsw_log8(8), 10);
        // Boundary counts 68..=71 index entry 17 in the 18-entry table.
        for count in 68..=71 {
            assert_eq!(hsw_log8(count), 20);
        }
        // Matches Haswell MRC 0xfffc8bf1 (interpolates from first failing point).
        assert_eq!(interpolate_vref(10, 2, 12, BER_LOG_TARGET), 115);
        assert_eq!(interpolate_vref(10, 8, 12, BER_LOG_TARGET), 108);
        assert_eq!(interpolate_vref(10, 1, 5, BER_LOG_TARGET), 125);
        assert_eq!(interpolate_vref(10, 9, 9, BER_LOG_TARGET), 110);
    }

    #[test]
    fn walk_retains_failed_seed_and_records_adjacent_errors() {
        let mut w = Walk::new(true);
        w.init(5, 10);
        let mut probes = [0u8; 4];
        for (i, slot) in probes.iter_mut().enumerate() {
            *slot = w.cur;
            let errs = match w.cur {
                5 => 2,
                6 => 16,
                _ => 0,
            };
            w.record(w.cur, errs);
            assert_eq!(w.done, i == 3);
        }
        assert_eq!(probes, [5, 4, 3, 6]);
        assert_eq!(w.last_pass, 4);
        assert_eq!(w.errors, [hsw_log8(2), hsw_log8(16)]);
    }

    #[test]
    fn walk_caps_at_bound_and_reports_zero_on_center_fail() {
        let mut all_pass = Walk::new(true);
        all_pass.init(53, 54);
        for _ in 0..4 {
            if all_pass.done {
                break;
            }
            all_pass.record(all_pass.cur, 0);
        }
        assert!(all_pass.done);
        assert_eq!(all_pass.result(true), 540);
        assert_eq!(all_pass.result(false), 540);

        let mut fail_zero = Walk::new(true);
        fail_zero.init(0, 54);
        fail_zero.record(0, 1);
        assert!(fail_zero.done);
        assert_eq!(fail_zero.result(true), 0);
    }

    #[test]
    fn shared_cursor_steps_monotonically_from_tested_position() {
        let mut walks = [Walk::new(true); 2];
        for w in &mut walks {
            w.init(0, 54);
        }
        let mut cur = 0u8;
        let mut seen = [0u8; 8];
        let mut n = 0usize;
        while n < seen.len() {
            seen[n] = cur;
            n += 1;
            let err = u32::from(cur > 5) * 16;
            for w in &mut walks {
                if !w.done {
                    w.record(cur, err);
                }
            }
            if walks.iter().all(|w| w.done) {
                break;
            }
            let need_inward = walks
                .iter()
                .filter(|w| !w.done)
                .any(|w| !(w.adj_pass && w.best_pass.is_some()));
            cur = next_shared_cursor(cur, 54, need_inward).unwrap();
        }
        assert_eq!(&seen[..n], &[0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(walks[0].last_pass, 5);
        assert_eq!(walks[1].last_pass, 5);
    }
}
