//! DDR IO optimization: read ODT, DIMM termination, drive strength, Tx
//! equalization and Rx bias, in the order and with the scoring of the
//! reference code.
//!
//! Termination cannot be compared on its own, because the best drive strength,
//! equalization and bias depend on it. Every termination candidate is therefore
//! a [`Trial`] that first re-optimizes those lane settings, and the trials are
//! compared afterwards.
//!
//! This follows the Haswell MRC. The Broadwell one also searches a second Rx
//! bias field and models power differently, which is not implemented.

use super::{
    ber_margin::{LimitKind, LimitParam, MarginLimits, byte_min, measure_byte},
    centering_2d::{self, Direction, TimeCentering},
    change_margin::{Adjustment, Lane, score_margin},
    configure_mc::{TrainingState, rx_bias_code},
    ddr3::{ModeRegisters, RTT_OHMS},
    flow::Margins,
    io_comp::{Global, LaneComp, signed, update_global},
    opt_score::{Headroom, OPEN, best_step, bus_power, weigh_power},
    spd::Topology,
    testing_io::{IoTest, Pattern, Profile, Stepping, select_ranks},
    timings::Clock,
    *,
};
use DDR_COMP_CTL_0 as ctl;

/// The Broadwell drive strength sweep, -17..=10.
const MAX_STEPS: usize = 28;
/// Two read ODT targets for each of up to four RTT_NOM pairs.
const MAX_TRIALS: usize = 8;
const ALL_RANKS: u8 = 0xf;
/// One margin that counts towards a decision.
#[derive(Clone, Copy)]
struct Eye {
    limit: LimitParam,
    /// Timing steps are coarser than voltage steps.
    weight: u16,
}
const READ: [Eye; 2] = [
    Eye {
        limit: LimitParam::RdV,
        weight: 1,
    },
    Eye {
        limit: LimitParam::RdT,
        weight: 2,
    },
];
const WRITE: [Eye; 2] = [
    Eye {
        limit: LimitParam::WrV,
        weight: 1,
    },
    Eye {
        limit: LimitParam::WrT,
        weight: 2,
    },
];

/// Per-lane setting under test.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Knob {
    Drive,
    ReadOdt,
    TxEq,
    RxBias,
}
impl Knob {
    const fn name(self) -> &'static str {
        match self {
            Self::Drive => "drive",
            Self::ReadOdt => "read ODT",
            Self::TxEq => "TxEq",
            Self::RxBias => "RxBias",
        }
    }

    const fn eyes(self) -> &'static [Eye; 2] {
        match self {
            Self::Drive | Self::TxEq => &WRITE,
            Self::ReadOdt | Self::RxBias => &READ,
        }
    }

    /// Number of neighbouring steps averaged before scoring.
    fn window(self, steps: usize) -> usize {
        match self {
            Self::RxBias => 3,
            Self::Drive | Self::ReadOdt | Self::TxEq if steps < 7 => (steps - 1).max(1),
            Self::Drive | Self::ReadOdt | Self::TxEq => 7,
        }
    }

    /// Steps to move away from the best point towards the safer side.
    const fn guard(self) -> i32 {
        match self {
            Self::Drive => 1,
            Self::TxEq => 2,
            Self::ReadOdt | Self::RxBias => 0,
        }
    }
}

struct Sweep {
    knob: Knob,
    ranks: u8,
    first: i32,
    last: i32,
    log_loops: u32,
    pattern: Pattern,
    /// Count power as well, and stop measuring an eye once it reaches the
    /// limit above which only power matters.
    power: bool,
}

type LaneValues = [[i8; 9]; 2];
/// Narrowest eye of any lane, by channel and [`Knob::eyes`] index.
type WorstEyes = [[u16; 2]; 2];

#[derive(Clone, Copy)]
struct Chosen {
    values: LaneValues,
    worst: WorstEyes,
}

/// Termination by channel and physical slot, as [`RTT_OHMS`] indices.
#[derive(Clone, Copy, Default)]
struct Termination {
    nom: [[u8; 2]; 2],
    wr: [[u8; 2]; 2],
}

#[derive(Clone, Copy)]
struct ChosenWrite {
    drive: LaneValues,
    tx_eq: [LaneValues; 4],
    worst: WorstEyes,
}

/// Which lane settings a trial optimizes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Read,
    Write,
    Both,
}

/// Lane settings and eyes reached with one termination candidate.
#[derive(Clone, Copy)]
struct Trial {
    term: Termination,
    odt_vref: i32,
    rx_bias: Option<Chosen>,
    write: Option<ChosenWrite>,
}
impl Trial {
    const EMPTY: Self = Self {
        term: Termination {
            nom: [[0; 2]; 2],
            wr: [[0; 2]; 2],
        },
        odt_vref: 0,
        rx_bias: None,
        write: None,
    };

    /// Every measured eye with its narrowest lane by channel.
    fn eyes(&self) -> impl Iterator<Item = (Eye, [u16; 2])> {
        let read = self.rx_bias.map(|bias| (READ, bias.worst));
        let write = self.write.map(|write| (WRITE, write.worst));
        read.into_iter()
            .chain(write)
            .flat_map(|(eyes, worst)| [0, 1].map(|e| (eyes[e], [worst[0][e], worst[1][e]])))
    }
}

struct Optimizer<'a> {
    m: MchBar,
    t: &'a Topology,
    clock: Clock,
    step: Stepping,
    ult: bool,
    s: &'a mut TrainingState,
    mrs: &'a mut ModeRegisters,
    limits: &'a MarginLimits,
    margins: &'a mut Margins,
}

impl Optimizer<'_> {
    fn lanes(&self) -> usize {
        usize::from(self.t.lanes)
    }

    fn limit(&self, eye: Eye, kind: LimitKind) -> u16 {
        self.limits
            .value(eye.limit, kind, self.t, self.ult, self.s.bdw)
    }

    fn headroom(&self, eye: Eye, best: u16) -> Headroom {
        Headroom {
            best,
            upm: self.limit(eye, LimitKind::Upm),
            power: self.limit(eye, LimitKind::Power),
        }
    }

    fn set(
        &mut self,
        knob: Knob,
        lane: (usize, usize),
        ranks: u8,
        value: i32,
        commit: bool,
    ) -> Result<(), Error> {
        let (ch, b) = lane;
        let which = match knob {
            Knob::Drive => {
                LaneComp::Drive.apply(self.m, self.s, ch, b, value, commit);
                return Ok(());
            }
            Knob::ReadOdt => {
                LaneComp::Odt.apply(self.m, self.s, ch, b, value, commit);
                return Ok(());
            }
            Knob::TxEq => Adjustment::TxEq,
            Knob::RxBias => Adjustment::RxBias,
        };
        Lane {
            channel: ch,
            byte: b,
            rankmask: ranks,
        }
        .adjust(
            self.m,
            self.t,
            self.s,
            self.mrs,
            which,
            value as i16,
            commit,
        )
    }

    fn set_all(
        &mut self,
        knob: Knob,
        ch: usize,
        ranks: u8,
        value: impl Fn(usize) -> i32,
    ) -> Result<(), Error> {
        for b in 0..self.lanes() {
            self.set(knob, (ch, b), ranks, value(b), true)?;
        }
        Ok(())
    }

    /// Global compensation code that the per-lane offsets are added to.
    fn global_code(&self, knob: Knob) -> Option<i32> {
        match knob {
            Knob::Drive => Some(DDR_DATA_COMP_0::RCOMP_DRV_UP.read(self.m.read32(0x3a00)) as i32),
            Knob::ReadOdt => Some(DDR_DATA_COMP_1::RCOMP_ODT_UP.read(self.m.read32(0x3a04)) as i32),
            Knob::TxEq | Knob::RxBias => None,
        }
    }

    /// CPU read ODT in ohms for a `DQ_ODT_VREF` code.
    fn odt_target(&self, vref: i32) -> i32 {
        let base = if self.ult { 100 } else { 50 };
        base * 96 / (vref + 48) - base
    }

    /// ODT legs that are on regardless of the compensation code.
    fn static_odt_legs(&self) -> i32 {
        16 * i32::from(!ctl::DISABLE_ODT_STATIC.is_set(self.s.comp_ctl[0]))
    }

    fn odt_vref(&self) -> i32 {
        signed(ctl::DQ_ODT_VREF.read(self.s.comp_ctl[0]), 5)
    }

    /// Raw power figure of one step; lower is better.
    fn step_power(&self, knob: Knob, ch: usize, value: i32) -> u16 {
        // Drivers and ODT burn power in inverse proportion to resistance.
        let inverse = |ohms: i32| (562 / ohms.max(1)) as u16;
        let code = self.global_code(knob).unwrap_or(0);
        match knob {
            Knob::Drive => {
                let vref = signed(ctl::DQ_DRV_VREF.read(self.s.comp_ctl[0]), 4);
                let reference = if self.ult { 120 } else { 75 };
                let target = reference * (32 - vref) / (vref + 32);
                inverse(target / 3 * (code * 3 + 48) / ((code + value) * 3 + 48))
            }
            Knob::ReadOdt => {
                let legs = self.static_odt_legs() + code;
                inverse(self.odt_target(self.odt_vref()) * legs / (legs + value))
            }
            Knob::TxEq => {
                let slot = usize::from(self.t.dimms[ch][0].is_none());
                let nominal = self.mrs.0[1][ch][slot] & 0x244 != 0;
                if self.t.dpc[ch] == 1 && !nominal {
                    1
                } else {
                    value as u16
                }
            }
            Knob::RxBias => {
                const RELATIVE_CURRENT: [u32; 8] = [33, 66, 88, 100, 133, 166, 200, 233];
                let default = rx_bias_code(self.m, self.clock, self.ult, self.s.bdw) as usize;
                let scale = (self.vdd_mv() * 1200 / 1000 + 1312) / 1000;
                (RELATIVE_CURRENT[value as usize] * scale / RELATIVE_CURRENT[default]) as u16
            }
        }
    }

    fn vdd_mv(&self) -> u32 {
        if self.ult { 1350 } else { 1500 }
    }

    /// Measure every step of one setting and commit the best one per lane.
    fn sweep(&mut self, cfg: &Sweep) -> Result<Chosen, Error> {
        let mut chosen = Chosen {
            values: [[0; 9]; 2],
            worst: [[u16::MAX; 2]; 2],
        };
        let (m, t) = (self.m, self.t);
        let eyes = cfg.knob.eyes();
        // Keep the sum of code and offset three steps inside the 6-bit range.
        let (first, last) = self
            .global_code(cfg.knob)
            .map_or((cfg.first, cfg.last), |code| {
                let first = cfg.first.max(3 - code);
                (first, cfg.last.min(0x3f - 3 - code).max(first))
            });
        let steps = ((last - first + 1) as usize).min(MAX_STEPS);

        // Set up REUT before selecting ranks, which programs the rank wrap.
        IoTest {
            loops: cfg.pattern.split_loops(cfg.log_loops),
            ..Profile::Basic.io_test()
        }
        .setup(m, t, self.step, t.channel_mask())?;
        let mut channels = 0;
        for ch in 0..2 {
            channels |= select_ranks(m, t, ch, t.rankmap[ch] & cfg.ranks);
        }
        if channels == 0 {
            return Ok(chosen);
        }
        let active = |ch: &usize| channels & (1 << ch) != 0;
        let rank = cfg.ranks.trailing_zeros() as usize;

        let mut raw = [[[[[0u16; 2]; 9]; 2]; MAX_STEPS]; 2];
        for (e, eye) in eyes.iter().enumerate() {
            if cfg.ranks == ALL_RANKS {
                byte_min(t, self.margins.data_eye(eye.limit));
            }
            let mut reach = eye.limit.param().max_step();
            if cfg.power {
                reach = reach.min((self.limit(*eye, LimitKind::Power) / 20) as u8);
            }
            for (i, measured) in raw[e][..steps].iter_mut().enumerate() {
                for ch in t.channels().filter(active) {
                    for b in 0..self.lanes() {
                        self.set(cfg.knob, (ch, b), cfg.ranks, first + i as i32, false)?;
                    }
                }
                let out = self.margins.data_eye(eye.limit);
                measure_byte(
                    m,
                    t,
                    self.s,
                    channels,
                    rank,
                    None,
                    eye.limit.param(),
                    cfg.pattern,
                    true,
                    reach,
                    out,
                )?;
                *measured = out[rank];
            }
        }

        for ch in t.channels().filter(active) {
            for b in 0..self.lanes() {
                let mut rows = [[0u16; MAX_STEPS]; 3];
                for (e, eye) in eyes.iter().enumerate() {
                    for i in 0..steps {
                        let [l, r] = raw[e][i][ch][b];
                        rows[e][i] = score_margin(l, r, eye.limit.param()) * eye.weight;
                    }
                }
                let best =
                    [0, 1].map(|e: usize| rows[e][..steps].iter().copied().max().unwrap_or(0));
                if cfg.power {
                    for i in 0..steps {
                        rows[2][i] = self.step_power(cfg.knob, ch, first + i as i32);
                    }
                    weigh_power(
                        &mut rows[2][..steps],
                        &best,
                        eyes.iter()
                            .zip(best)
                            .map(|(eye, best)| self.headroom(*eye, best / eye.weight)),
                    );
                }
                let [v, time, power] = &rows;
                let rows = [&v[..steps], &time[..steps], &power[..steps]];
                let used = if cfg.power { 3 } else { 2 };
                let i = best_step(
                    &rows[..used],
                    cfg.knob.window(steps),
                    false,
                    cfg.knob.guard(),
                );
                let value = first + i as i32;
                self.set(cfg.knob, (ch, b), cfg.ranks, value, true)?;
                fstart_log::debug!("OPT {} ch{} b{}: {}", cfg.knob.name(), ch, b, value);
                chosen.values[ch][b] = value as i8;
                for (e, eye) in eyes.iter().enumerate() {
                    let sides = raw[e][i][ch][b];
                    self.margins.data_eye(eye.limit)[rank][ch][b] = sides;
                    chosen.worst[ch][e] = chosen.worst[ch][e].min(sides[0] + sides[1]);
                }
            }
        }
        Ok(chosen)
    }

    fn center_timing(
        &mut self,
        direction: Direction,
        channels: u8,
        log_loops: u32,
    ) -> Result<(), Error> {
        let eye = match direction {
            Direction::Read => LimitParam::RdT,
            Direction::Write => LimitParam::WrT,
        };
        TimeCentering {
            channels,
            log_loops,
            ..TimeCentering::new(direction)
        }
        .train(
            self.m,
            self.t,
            self.step,
            self.s,
            self.margins.data_eye(eye),
        )
    }

    fn center_read(&mut self) -> Result<(), Error> {
        let Margins { rd_t, rd_v, .. } = self.margins;
        centering_2d::center_read_voltage(self.m, self.t, self.step, self.s, rd_t, rd_v)?;
        self.center_timing(Direction::Read, 3, 15)
    }

    /// Voltage is always centered on both channels.
    fn center_write(&mut self, timing_channels: u8) -> Result<(), Error> {
        let Margins { wr_t, wr_v, .. } = self.margins;
        centering_2d::train_write_voltage_2d(self.m, self.t, self.step, self.s, wr_t, wr_v)?;
        self.center_timing(Direction::Write, timing_channels, 15)
    }

    fn set_odt_vref(&mut self, vref: i32) -> u32 {
        update_global(self.m, self.t, self.s, Global::DqOdt, vref, true)
    }

    /// RTT_NOM and RTT_WR indices to program for a slot. ULT never uses RTT_NOM.
    /// On traditional a lone DIMM terminates writes with RTT_NOM instead of
    /// RTT_WR.
    fn slot_rtt(&self, term: &Termination, ch: usize, slot: usize) -> (u8, u8) {
        let (nom, wr) = (term.nom[ch][slot], term.wr[ch][slot]);
        if self.ult {
            (0, wr)
        } else if self.t.dpc[ch] == 1 {
            (wr, 0)
        } else {
            (nom, wr)
        }
    }

    fn set_termination(&mut self, ch: usize, term: &Termination) -> Result<(), Error> {
        for slot in 0..2 {
            let (nom, wr) = self.slot_rtt(term, ch, slot);
            Lane {
                channel: ch,
                byte: 0,
                rankmask: 3 << (2 * slot),
            }
            .adjust(
                self.m,
                self.t,
                self.s,
                self.mrs,
                Adjustment::DimmOdt,
                i16::from(wr << 4 | nom),
                true,
            )?;
        }
        Ok(())
    }

    /// Set the termination of `trial` before this. Optimizes the settings that
    /// depend on it.
    fn run_trial(&mut self, trial: &mut Trial, ranks: u8, scope: Scope) -> Result<(), Error> {
        if scope != Scope::Write {
            trial.rx_bias = Some(self.sweep(&Sweep {
                knob: Knob::RxBias,
                ranks,
                first: 0,
                last: 7,
                log_loops: 15,
                pattern: Pattern::ReadTurn,
                power: false,
            })?);
        }
        if scope != Scope::Read {
            let drive = self.sweep(&Sweep {
                knob: Knob::Drive,
                ranks,
                first: -11,
                last: 12,
                log_loops: 15,
                pattern: Pattern::Basic,
                power: false,
            })?;
            let mut write = ChosenWrite {
                drive: drive.values,
                tx_eq: [[[0; 9]; 2]; 4],
                worst: [[u16::MAX; 2]; 2],
            };
            for rank in self.populated_ranks(ranks) {
                let eq = self.sweep(&Sweep::tx_eq(rank, false))?;
                write.tx_eq[rank] = eq.values;
                let worst = write.worst.iter_mut().flatten();
                for (worst, new) in worst.zip(eq.worst.iter().flatten()) {
                    *worst = (*worst).min(*new);
                }
            }
            trial.write = Some(write);
        }
        Ok(())
    }

    fn populated_ranks(&self, ranks: u8) -> impl Iterator<Item = usize> + use<> {
        let mask = (self.t.rankmap[0] | self.t.rankmap[1]) & ranks;
        (0..4).filter(move |r| mask & (1 << r) != 0)
    }

    /// Go back to the settings that `trial` ended with.
    fn restore_trial(&mut self, trial: &Trial, ch: usize, ranks: u8) -> Result<(), Error> {
        self.set_termination(ch, &trial.term)?;
        if let Some(bias) = &trial.rx_bias {
            self.set_all(Knob::RxBias, ch, ranks, |b| bias.values[ch][b].into())?;
        }
        if let Some(write) = &trial.write {
            self.set_all(Knob::Drive, ch, ranks, |b| write.drive[ch][b].into())?;
            for rank in self.populated_ranks(ranks) {
                self.set_all(Knob::TxEq, ch, 1 << rank, |b| {
                    write.tx_eq[rank][ch][b].into()
                })?;
            }
        }
        Ok(())
    }

    fn trial_power(&self, trial: &Trial, ch: usize, slots: u8) -> u16 {
        let (mut ron, mut nom, mut wr, mut n) = (0, 0, OPEN, 0);
        for slot in (0..2).filter(|slot| slots & (1 << slot) != 0) {
            ron += 240 / (6 + u32::from(self.mrs.0[1][ch][slot] >> 1 & 1));
            let ohms = |index: u8| match RTT_OHMS[usize::from(index)] {
                0 => None,
                ohms => Some(ohms),
            };
            let write = ohms(trial.term.wr[ch][slot]);
            // The lone DIMM of a channel is never the terminating other one.
            let nominal = if self.t.dpc[ch] == 1 {
                OPEN
            } else {
                ohms(trial.term.nom[ch][slot]).unwrap_or(OPEN)
            };
            wr = write.unwrap_or(nominal);
            nom += u32::from(nominal);
            n += 1;
        }
        if n == 0 {
            return 0;
        }
        nom /= n;
        if (121..u32::from(OPEN)).contains(&nom) {
            nom = 240;
        }
        bus_power(
            self.vdd_mv(),
            ron / n,
            self.odt_target(trial.odt_vref) as u32,
            nom,
            wr.into(),
        )
    }

    fn best_trial(&self, trials: &[Trial], ch: usize, slots: u8) -> usize {
        let mut rows = [[0u16; MAX_TRIALS]; 5];
        let mut eyes = [READ[0]; 4];
        // All trials of one search measured the same eyes.
        let used = trials[0].eyes().count();
        for (i, trial) in trials.iter().enumerate() {
            for (e, (eye, worst)) in trial.eyes().enumerate() {
                rows[e][i] = worst[ch].min(self.limit(eye, LimitKind::Power));
                eyes[e] = eye;
            }
        }
        for (i, trial) in trials.iter().enumerate() {
            rows[used][i] = self.trial_power(trial, ch, slots);
        }
        let n = trials.len();
        let mut best = [0; 4];
        for (best, row) in best.iter_mut().zip(&rows[..used]) {
            *best = row[..n].iter().copied().max().unwrap_or(0);
        }
        weigh_power(
            &mut rows[used][..n],
            &best[..used],
            eyes.iter()
                .zip(best)
                .take(used)
                .map(|(eye, best)| self.headroom(*eye, best)),
        );
        let rows = rows.each_ref().map(|row| &row[..n]);
        best_step(&rows[..=used], 1, true, 0)
    }

    fn slots(&self, ch: usize) -> u8 {
        (0..2)
            .filter(|&slot| self.t.dimms[ch][slot].is_some())
            .fold(0, |acc, slot| acc | 1 << slot)
    }

    /// Reset the write settings to where every search starts.
    fn reset_write(&mut self, drive: bool) -> Result<(), Error> {
        for ch in self.t.channels() {
            if drive {
                self.set_all(Knob::Drive, ch, ALL_RANKS, |_| 0)?;
            }
            self.set_all(Knob::TxEq, ch, ALL_RANKS, |_| 12)?;
        }
        Ok(())
    }

    /// Choose the CPU read ODT target, together with RTT_NOM when a channel has
    /// two DIMMs. Returns the termination the RTT_WR search starts from.
    fn train_read_odt(&mut self, any_2dpc: bool) -> Result<Termination, Error> {
        let mut trials = [Trial::EMPTY; MAX_TRIALS];
        let mut n = 0;
        let lowest = u8::from(!self.ult);
        let candidates = lowest..=lowest + u8::from(any_2dpc);
        let scope = if any_2dpc { Scope::Both } else { Scope::Read };
        for odt_vref in [-16, 0] {
            for a in candidates.clone() {
                for b in candidates.clone() {
                    self.reset_write(true)?;
                    let term = Termination {
                        nom: [[a, b]; 2],
                        wr: [[2; 2]; 2],
                    };
                    self.set_odt_vref(odt_vref);
                    for ch in self.t.channels() {
                        self.set_termination(ch, &term)?;
                    }
                    if any_2dpc && (a == 1 || b == 1) {
                        self.center_read()?;
                    }
                    trials[n] = Trial {
                        term,
                        odt_vref,
                        ..Trial::EMPTY
                    };
                    self.run_trial(&mut trials[n], ALL_RANKS, scope)?;
                    n += 1;
                }
            }
        }

        let mut term = Termination::default();
        let mut codes = [0; 2];
        let (mut sum, mut channels) = (0, 0);
        for ch in self.t.channels() {
            let best = self.best_trial(&trials[..n], ch, self.slots(ch));
            let trial = trials[best];
            fstart_log::debug!("OPT ch{}: read ODT vref {}", ch, trial.odt_vref);
            // The code depends on whether the static legs are on by now.
            codes[ch] = self.set_odt_vref(trial.odt_vref) as i32;
            self.restore_trial(&trial, ch, ALL_RANKS)?;
            term.nom[ch] = trial.term.nom[ch];
            term.wr[ch] = trial.term.wr[ch];
            sum += trial.odt_vref;
            channels += 1;
        }
        // Both channels share the target. Each lane makes up the difference.
        let code = self.set_odt_vref(sum / channels) as i32;
        if channels == 2 {
            for ch in 0..2 {
                let offsets =
                    self.s.comp[ch].map(|word| signed(DDR_DATA_OFFSET_COMP::ODT_UP.read(word), 5));
                self.set_all(Knob::ReadOdt, ch, ALL_RANKS, |b| {
                    offsets[b] + codes[ch] - code
                })?;
            }
        }
        self.center_read()?;
        Ok(term)
    }

    /// Choose the termination each DIMM uses while it is written to.
    fn train_write_termination(
        &mut self,
        mut term: Termination,
        any_1dpc: bool,
    ) -> Result<(), Error> {
        for slot in 0..2 {
            let ranks = 3 << (2 * slot);
            if self.populated_ranks(ranks).next().is_none() {
                continue;
            }
            let mut trials = [Trial::EMPTY; 3];
            let mut n = 0;
            // Leave RTT_WR off only when some channel has a single DIMM. The
            // reference then allows it on the other channel as well.
            for wr in u8::from(!any_1dpc)..3 {
                for ch in 0..2 {
                    term.wr[ch][slot] = wr;
                }
                for ch in self.t.channels() {
                    self.set_termination(ch, &term)?;
                }
                if wr == 0 {
                    let channels = self.t.channels();
                    let channels = channels.filter(|&ch| self.t.rankmap[ch] & ranks != 0);
                    self.center_write(channels.fold(0, |mask, ch| mask | 1 << ch))?;
                }
                trials[n] = Trial {
                    term,
                    odt_vref: self.odt_vref(),
                    ..Trial::EMPTY
                };
                self.run_trial(&mut trials[n], ranks, Scope::Write)?;
                n += 1;
            }
            for ch in self.t.channels() {
                if self.t.rankmap[ch] & ranks == 0 {
                    continue;
                }
                let best = self.best_trial(&trials[..n], ch, 1 << slot);
                let trial = trials[best];
                fstart_log::debug!("OPT ch{}: RTT_WR index {}", ch, trial.term.wr[ch][slot]);
                self.restore_trial(&trial, ch, ranks)?;
                term.wr[ch][slot] = trial.term.wr[ch][slot];
            }
        }
        Ok(())
    }

    fn train_tx_eq(&mut self) -> Result<(), Error> {
        for rank in self.populated_ranks(ALL_RANKS) {
            self.sweep(&Sweep::tx_eq(rank, true))?;
        }
        self.center_timing(Direction::Write, 3, 15)
    }

    fn train_read_odt_lanes(&mut self) -> Result<(), Error> {
        let code = self.global_code(Knob::ReadOdt).unwrap_or(0);
        let legs = self.static_odt_legs() + code;
        let (highest, lowest) = match (self.ult, self.s.bdw) {
            (true, false) => (230, 80),
            (true, true) => (230, 30),
            (false, false) => (180, 80),
            (false, true) => (180, 30),
        };
        // Offset at which the lane reaches a given resistance.
        let total = self.odt_target(self.odt_vref()) * legs;
        let first = (total / highest - legs).max(-16);
        let last = (total / lowest - legs).min(first + 23).clamp(first, 15);
        self.sweep(&Sweep {
            knob: Knob::ReadOdt,
            ranks: ALL_RANKS,
            first,
            last,
            log_loops: 17,
            pattern: Pattern::ReadTurn,
            power: true,
        })?;
        self.center_timing(Direction::Read, 3, 17)
    }

    fn train_rx_bias(&mut self) -> Result<(), Error> {
        self.sweep(&Sweep {
            knob: Knob::RxBias,
            ranks: ALL_RANKS,
            first: 0,
            last: 7,
            log_loops: 15,
            pattern: Pattern::Basic,
            power: true,
        })?;
        self.center_timing(Direction::Read, 3, 15)
    }

    fn train(&mut self) -> Result<(), Error> {
        let any = |dpc: u8| self.t.channels().any(|ch| self.t.dpc[ch] == dpc);
        let (any_1dpc, any_2dpc) = (any(1), any(2));
        let term = self.train_read_odt(any_2dpc)?;
        self.train_write_termination(term, any_1dpc)?;
        self.reset_write(false)?;
        self.sweep(&Sweep {
            knob: Knob::Drive,
            ranks: ALL_RANKS,
            first: if self.s.bdw { -17 } else { -13 },
            last: 10,
            log_loops: 15,
            pattern: Pattern::Basic,
            power: true,
        })?;
        self.center_write(3)?;
        self.train_tx_eq()?;
        self.train_read_odt_lanes()?;
        self.train_rx_bias()
    }
}

impl Sweep {
    fn tx_eq(rank: usize, power: bool) -> Self {
        Self {
            knob: Knob::TxEq,
            ranks: 1 << rank,
            first: 0,
            last: 11,
            log_loops: 15,
            pattern: Pattern::Basic,
            power,
        }
    }
}

/// Run the DDR3 IO optimization. DIMM Ron is an LPDDR3-only step. Slew rate
/// and Rx equalization training are off in the shipped policy.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit hardware training context"
)]
pub(super) fn train_all(
    m: MchBar,
    t: &Topology,
    clock: Clock,
    step: Stepping,
    ult: bool,
    s: &mut TrainingState,
    mrs: &mut ModeRegisters,
    limits: &MarginLimits,
    margins: &mut Margins,
) -> Result<(), Error> {
    Optimizer {
        m,
        t,
        clock,
        step,
        ult,
        s,
        mrs,
        limits,
        margins,
    }
    .train()
}
