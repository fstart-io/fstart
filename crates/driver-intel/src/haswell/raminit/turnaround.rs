//! Roundtrip/IO-latency optimization (`OPTRT`) and turnaround timing training
//! (`TAT`).

use super::{
    ber_margin::{LimitKind, LimitParam, MarginLimits, measure_byte},
    centering::EyeMargins,
    change_margin::{Param, score_margin, set_rx, set_tx},
    configure_mc::{TrainingState, io},
    ddr3::{self, ModeRegisters, ResetPin},
    late_command::{encode, write_ctl_cke},
    reut::{read_qword, write_qword},
    spd::Topology,
    testing_io::{Address, Axis, Commands, IoTest, Pattern, Stepping, select_ranks},
    timings::Clock,
    *,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum TaParam {
    RdRdDr,
    RdRdDd,
    WrWrDr,
    WrWrDd,
    WrRdDr,
    WrRdDd,
    OdtSaDelay,
    OdtSaDur,
}

#[derive(Clone, Copy)]
struct TatDesc {
    param: TaParam,
    commands: Commands,
    pattern: Pattern,
    cachelines: u32,
    wdb_rate: u32,
    rank_mode: u8, // bit0 = DR, bit1 = DD
    step: i8,      // +1 tightens upward, -1 tightens downward
    guard: i8,     // applied after selecting best passing candidate
    per_byte: bool,
}

const TAT_DESCS: [TatDesc; 8] = [
    TatDesc {
        param: TaParam::OdtSaDelay,
        commands: Commands::OdtTurn,
        pattern: Pattern::OdtTurn,
        cachelines: 128,
        wdb_rate: 13,
        rank_mode: 3,
        step: 1,
        guard: -1,
        per_byte: true,
    },
    TatDesc {
        param: TaParam::OdtSaDur,
        commands: Commands::OdtTurn,
        pattern: Pattern::OdtTurn,
        cachelines: 128,
        wdb_rate: 13,
        rank_mode: 3,
        step: -1,
        guard: 1,
        per_byte: true,
    },
    TatDesc {
        param: TaParam::RdRdDr,
        commands: Commands::WriteRead,
        pattern: Pattern::Basic,
        cachelines: 128,
        wdb_rate: 13,
        rank_mode: 1,
        step: -1,
        guard: 0,
        per_byte: false,
    },
    TatDesc {
        param: TaParam::RdRdDd,
        commands: Commands::WriteRead,
        pattern: Pattern::Basic,
        cachelines: 128,
        wdb_rate: 13,
        rank_mode: 2,
        step: -1,
        guard: 0,
        per_byte: false,
    },
    TatDesc {
        param: TaParam::WrWrDr,
        commands: Commands::WriteRead,
        pattern: Pattern::Basic,
        cachelines: 128,
        wdb_rate: 13,
        rank_mode: 1,
        step: -1,
        guard: 0,
        per_byte: false,
    },
    TatDesc {
        param: TaParam::WrWrDd,
        commands: Commands::WriteRead,
        pattern: Pattern::Basic,
        cachelines: 128,
        wdb_rate: 13,
        rank_mode: 2,
        step: -1,
        guard: 0,
        per_byte: false,
    },
    TatDesc {
        param: TaParam::WrRdDr,
        commands: Commands::WriteReadTurn,
        pattern: Pattern::WriteTurn,
        cachelines: 128,
        wdb_rate: 13,
        rank_mode: 1,
        step: -1,
        guard: 0,
        per_byte: false,
    },
    TatDesc {
        param: TaParam::WrRdDd,
        commands: Commands::WriteReadTurn,
        pattern: Pattern::WriteTurn,
        cachelines: 128,
        wdb_rate: 13,
        rank_mode: 2,
        step: -1,
        guard: 0,
        per_byte: false,
    },
];

/// Maps populated rankmask (0..=15) to log2phys table group index (0..=5, 15 = none).
const TAT_RANK_MAP: [usize; 16] = [15, 15, 15, 4, 15, 3, 15, 1, 15, 15, 15, 15, 5, 2, 15, 0];
const TAT_LOG2PHYS: [[u32; 6]; 2] = [
    [0x3232_0101, 0x2010_1010, 0x2323_2320, 0x20, 0x10, 0x23],
    [0x2130_3120, 0x2120, 0x3020, 0x20, 0, 0],
];

fn set_ta(
    m: MchBar,
    s: &mut TrainingState,
    ch: usize,
    param: TaParam,
    value: i8,
    byte: usize,
    commit: bool,
) {
    match param {
        TaParam::RdRdDr | TaParam::RdRdDd => {
            let off = mc(0x4004, ch);
            let field = if param == TaParam::RdRdDr {
                TC_BANK_RANK_A::TRDRD_DR
            } else {
                TC_BANK_RANK_A::TRDRD_DD
            };
            m.write32(off, field.val(value as u32 & 0xf).modify(m.read32(off)));
        }
        TaParam::WrWrDr | TaParam::WrWrDd | TaParam::WrRdDr | TaParam::WrRdDd => {
            let off = mc(0x4008, ch);
            let field = match param {
                TaParam::WrWrDr => TC_BANK_RANK_B::TWRWR_DR,
                TaParam::WrWrDd => TC_BANK_RANK_B::TWRWR_DD,
                TaParam::WrRdDr => TC_BANK_RANK_B::TWRRD_DR,
                _ => TC_BANK_RANK_B::TWRRD_DD,
            };
            m.write32(off, field.val(value as u32 & 0xf).modify(m.read32(off)));
        }
        TaParam::OdtSaDelay => {
            let base = s.dq1[ch][byte];
            let cur = ((DDR_DATA_CONTROL_1::ODT_DELAY.read(base) << 28) as i32) >> 28;
            let delay = (cur + i32::from(value)).clamp(-4, 6) as u32;
            let word = (DDR_DATA_CONTROL_1::ODT_DELAY.val(delay)
                + DDR_DATA_CONTROL_1::SENSE_AMP_DELAY.val(delay))
            .modify(base);
            m.write32(
                super::configure_mc::DdrioReg::Control1.byte(s.bdw, ch, byte),
                word,
            );
            if commit {
                s.dq1[ch][byte] = word;
            }
        }
        TaParam::OdtSaDur => {
            let base = s.dq1[ch][byte];
            let cur = DDR_DATA_CONTROL_1::ODT_DURATION.read(base) as i32;
            let dur = (cur + i32::from(value)).clamp(0, 7) as u32;
            let word = (DDR_DATA_CONTROL_1::ODT_DURATION.val(dur)
                + DDR_DATA_CONTROL_1::SENSE_AMP_DURATION.val(dur))
            .modify(base);
            m.write32(
                super::configure_mc::DdrioReg::Control1.byte(s.bdw, ch, byte),
                word,
            );
            if commit {
                s.dq1[ch][byte] = word;
            }
        }
    }
}

fn set_rt_io(m: MchBar, ch: usize, rankmask: u8, rt_val: u8) -> bool {
    let rt_off = mc(0x4024, ch);
    let io_off = mc(0x4028, ch);
    let mut rt_bytes = m.read32(rt_off).to_le_bytes();
    let mut io_word = m.read32(io_off);
    for r in 0..4 {
        if rankmask & (1 << r) == 0 {
            continue;
        }
        let old_io = (io_word >> (4 * r)) & 0xf;
        let new_io = i32::from(rt_val) + old_io as i32 - i32::from(rt_bytes[r]);
        if !(0..=15).contains(&new_io) {
            return false;
        }
        rt_bytes[r] = rt_val & 0x3f;
        io_word = (io_word & !(0xf << (4 * r))) | ((new_io as u32) << (4 * r));
    }
    m.write32(rt_off, u32::from_le_bytes(rt_bytes));
    m.write32(io_off, io_word);
    true
}

fn init_odt_sa(m: MchBar, t: &Topology, c: Clock, s: &mut TrainingState, extra: i32) {
    let qclk = c.qclk_ps().max(1);
    let min_sep = (80_000 / qclk).max(128) as i32;
    let lanes = usize::from(t.lanes);
    for ch in t.channels() {
        for b in 0..lanes {
            let mut min_r = 512i32;
            let mut max_r = 0i32;
            for r in t.populated_ranks(ch) {
                let rcven = DDR_DATA_RX_TRAIN_RANK::RCVEN.read(s.rx[ch][r][b]) as i32;
                min_r = min_r.min(rcven);
                max_r = max_r.max(rcven);
            }
            let max_cyc = (max_r >> 6) + 1;
            let min_cyc = ((min_r - min_sep) >> 6) - extra;
            let delay = min_cyc.clamp(-4, 6);
            let dur = (max_cyc - delay - 1 + extra).clamp(0, 7);
            let word = (DDR_DATA_CONTROL_1::ODT_DELAY.val(delay as u32)
                + DDR_DATA_CONTROL_1::ODT_DURATION.val(dur as u32)
                + DDR_DATA_CONTROL_1::SENSE_AMP_DELAY.val(delay as u32)
                + DDR_DATA_CONTROL_1::SENSE_AMP_DURATION.val(dur as u32))
            .modify(s.dq1[ch][b]);
            s.dq1[ch][b] = word;
            m.write32(
                super::configure_mc::DdrioReg::Control1.byte(s.bdw, ch, b),
                word,
            );
        }
    }
}

struct PiSnapshot {
    clk: [u32; 2],
    ctl: [u32; 2],
    cmd_n: [u32; 2],
    cmd_s: [u32; 2],
}

impl PiSnapshot {
    fn capture(m: MchBar, chanmask: u8) -> Self {
        let mut snap = Self {
            clk: [0; 2],
            ctl: [0; 2],
            cmd_n: [0; 2],
            cmd_s: [0; 2],
        };
        for ch in (0..2).filter(|&c| chanmask & (1 << c) != 0) {
            snap.clk[ch] = m.read32(io(0x180c, ch, 0, 0));
            snap.ctl[ch] = m.read32(io(0x1c18, ch, 0, 0));
            snap.cmd_n[ch] = m.read32(io(0x1408, ch, 0, 0));
            snap.cmd_s[ch] = m.read32(io(0x1a08, ch, 0, 0));
        }
        snap
    }

    fn restore(&self, m: MchBar, t: &Topology, s: &TrainingState, chanmask: u8) {
        let lanes = usize::from(t.lanes);
        for ch in (0..2).filter(|&c| chanmask & (1 << c) != 0) {
            m.write32(io(0x180c, ch, 0, 0), self.clk[ch]);
            let ctl = [0, 1, 2, 3].map(|g| ((self.ctl[ch] >> (7 * g)) & 127) as i32);
            write_ctl_cke(m, ch, ctl);
            m.write32(io(0x1408, ch, 0, 0), self.cmd_n[ch]);
            m.write32(io(0x1a08, ch, 0, 0), self.cmd_s[ch]);
            m.write32(io(0x1208, ch, 0, 0), self.cmd_s[ch]);
            for r in t.populated_ranks(ch) {
                for b in 0..lanes {
                    set_rx(m, s.bdw, ch, r, b, s.rx[ch][r][b]);
                    set_tx(m, s.bdw, ch, r, b, s.tx[ch][r][b]);
                }
            }
        }
    }
}

#[expect(clippy::too_many_arguments, reason = "explicit CA PI shift inputs")]
fn shift_ca_all(
    m: MchBar,
    t: &Topology,
    s: &TrainingState,
    mrs: &ModeRegisters,
    pin: &mut ResetPin<'_>,
    snap: &PiSnapshot,
    chanmask: u8,
    rankmask: u8,
    off: i32,
) -> Result<u8, Error> {
    let lanes = usize::from(t.lanes);
    for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
        let mut clk = [0i32; 4];
        let mut ctl = [0i32; 4];
        for r in 0..4 {
            let base_clk = ((snap.clk[ch] >> (7 * r)) & 127) as i32;
            let base_ctl = ((snap.ctl[ch] >> (7 * r)) & 127) as i32;
            let active = (t.rankmap[ch] & rankmask) & (1 << r) != 0;
            clk[r] = if active {
                (base_clk + off).rem_euclid(128)
            } else {
                base_clk
            };
            ctl[r] = if active {
                (base_ctl + off).clamp(0, 127)
            } else {
                base_ctl
            };
            if active {
                for b in 0..lanes {
                    let rx = s.rx[ch][r][b];
                    let rcven =
                        (DDR_DATA_RX_TRAIN_RANK::RCVEN.read(rx) as i32 + off).clamp(0, 511) as u32;
                    set_rx(
                        m,
                        s.bdw,
                        ch,
                        r,
                        b,
                        DDR_DATA_RX_TRAIN_RANK::RCVEN.val(rcven).modify(rx),
                    );
                    let tx = s.tx[ch][r][b];
                    let dq = DDR_DATA_TX_TRAIN_RANK::DQ_DELAY
                        .read(tx)
                        .wrapping_add_signed(off);
                    let dqs = DDR_DATA_TX_TRAIN_RANK::DQS_DELAY
                        .read(tx)
                        .wrapping_add_signed(off);
                    set_tx(
                        m,
                        s.bdw,
                        ch,
                        r,
                        b,
                        (DDR_DATA_TX_TRAIN_RANK::DQ_DELAY.val(dq)
                            + DDR_DATA_TX_TRAIN_RANK::DQS_DELAY.val(dqs))
                        .modify(tx),
                    );
                }
            }
        }
        m.write32(io(0x180c, ch, 0, 0), encode(&clk));
        write_ctl_cke(m, ch, ctl);
        let cn =
            [0, 1, 2, 3].map(|g| (((snap.cmd_n[ch] >> (7 * g)) & 127) as i32 + off).clamp(0, 127));
        let cs =
            [0, 1, 2, 3].map(|g| (((snap.cmd_s[ch] >> (7 * g)) & 127) as i32 + off).clamp(0, 127));
        m.write32(io(0x1408, ch, 0, 0), encode(&cn));
        m.write32(io(0x1a08, ch, 0, 0), encode(&cs));
        m.write32(io(0x1208, ch, 0, 0), encode(&cs));
    }
    ddr3::sync_io(m)?;
    ddr3::reset_and_program(m, t, mrs, true, pin)
}

#[expect(
    clippy::too_many_arguments,
    reason = "explicit clock skew shift inputs"
)]
fn shift_clk_skew(
    m: MchBar,
    t: &Topology,
    s: &TrainingState,
    mrs: &ModeRegisters,
    pin: &mut ResetPin<'_>,
    snap: &PiSnapshot,
    chanmask: u8,
    off: i32,
    mode: usize,
) -> Result<u8, Error> {
    let pos_mask = if mode == 1 { 0x3u8 } else { 0x5u8 };
    let neg_mask = if mode == 1 { 0xcu8 } else { 0xau8 };
    let lanes = usize::from(t.lanes);
    for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
        let mut pi = [0i32; 4];
        for r in 0..4 {
            let base = ((snap.clk[ch] >> (7 * r)) & 127) as i32;
            let delta = if t.rankmap[ch] & (1 << r) == 0 {
                0
            } else if pos_mask & (1 << r) != 0 {
                off
            } else if neg_mask & (1 << r) != 0 {
                -off
            } else {
                0
            };
            pi[r] = (base + delta).rem_euclid(128);
            if delta != 0 {
                for b in 0..lanes {
                    let rx = s.rx[ch][r][b];
                    let rcven = (DDR_DATA_RX_TRAIN_RANK::RCVEN.read(rx) as i32 + delta)
                        .clamp(0, 511) as u32;
                    set_rx(
                        m,
                        s.bdw,
                        ch,
                        r,
                        b,
                        DDR_DATA_RX_TRAIN_RANK::RCVEN.val(rcven).modify(rx),
                    );
                    let tx = s.tx[ch][r][b];
                    let dq = DDR_DATA_TX_TRAIN_RANK::DQ_DELAY
                        .read(tx)
                        .wrapping_add_signed(delta);
                    let dqs = DDR_DATA_TX_TRAIN_RANK::DQS_DELAY
                        .read(tx)
                        .wrapping_add_signed(delta);
                    set_tx(
                        m,
                        s.bdw,
                        ch,
                        r,
                        b,
                        (DDR_DATA_TX_TRAIN_RANK::DQ_DELAY.val(dq)
                            + DDR_DATA_TX_TRAIN_RANK::DQS_DELAY.val(dqs))
                        .modify(tx),
                    );
                }
            }
        }
        m.write32(io(0x180c, ch, 0, 0), encode(&pi));
    }
    ddr3::sync_io(m)?;
    ddr3::reset_and_program(m, t, mrs, true, pin)
}

fn program_log2phys(m: MchBar, t: &Topology, chanmask: u8, mode: usize) {
    for ch in 0..2 {
        if chanmask & (1 << ch) == 0 {
            let _ = select_ranks(m, t, ch, 0);
            continue;
        }
        let ranks = t.rankmap[ch];
        let mut seq = if TAT_RANK_MAP[ranks as usize] != 15 {
            TAT_LOG2PHYS[mode][TAT_RANK_MAP[ranks as usize]]
        } else {
            0x3210
        };
        let mut word = 0u32;
        let mut count = 0u32;
        while seq != 0 {
            let phys = seq & 0xf;
            seq >>= 4;
            if ranks & (1 << phys) != 0 {
                word |= phys << (count * 4);
                count += 1;
            }
        }
        m.write32(0x4930 + 4 * ch as u32, word);
        let wrap_off = 0x48e8 + 8 * ch as u32;
        write_qword(
            m,
            wrap_off,
            REUT_SEQ_BASE_ADDR::RANK_ADDR
                .val(u64::from(count.saturating_sub(1)))
                .modify(read_qword(m, wrap_off)),
        );
        let cfg_off = 0x48a8 + 8 * ch as u32;
        write_qword(
            m,
            cfg_off,
            REUT_SEQ_CFG::GLOBAL_CONTROL
                .val(u64::from(count != 0))
                .modify(read_qword(m, cfg_off)),
        );
    }
}

fn setup_tat(
    m: MchBar,
    t: &Topology,
    step: Stepping,
    chanmask: u8,
    desc: &TatDesc,
    loops: u32,
) -> Result<(), Error> {
    let rate = u32::from(matches!(
        desc.commands,
        Commands::WriteReadTurn | Commands::OdtTurn
    ));
    IoTest {
        commands: desc.commands,
        cachelines: desc.cachelines,
        loops,
        address: Address {
            rank: Axis {
                start: 0,
                stop: 7,
                rate,
                inc: 1,
                wrap: false,
            },
            col: Axis {
                start: 0,
                stop: 1023,
                rate,
                inc: 1,
                wrap: false,
            },
            ..Address::default()
        },
        stop_on_error: 0,
        wdb_start: 0,
        wdb_stop: 7,
        wdb_rate: desc.wdb_rate,
        pattern: desc.pattern,
        en_cadb: false,
        wait: 0,
    }
    .setup(m, t, step, chanmask)
}

#[expect(clippy::too_many_arguments, reason = "explicit hardware sweep inputs")]
fn sweep_tat(
    m: MchBar,
    t: &Topology,
    step: Stepping,
    ult: bool,
    s: &mut TrainingState,
    mrs: &ModeRegisters,
    pin: &mut ResetPin<'_>,
    limits: &MarginLimits,
    margins: &mut EyeMargins,
    desc: &TatDesc,
    params: &[(Param, LimitParam)],
    start: i8,
    stop: i8,
) -> Result<(), Error> {
    if start >= stop {
        return Ok(());
    }
    let mut mode_ch = [0u8; 2];
    for ch in t.channels() {
        let ranks = t.rankmap[ch];
        if desc.rank_mode & 2 != 0 && t.dpc[ch] == 2 {
            mode_ch[1] |= 1 << ch;
        }
        if desc.rank_mode & 1 != 0 && (ranks & 0xc == 0xc || ranks & 3 == 3) {
            mode_ch[0] |= 1 << ch;
        }
        if desc.per_byte && mode_ch[0] & (1 << ch) == 0 {
            mode_ch[0] |= 1 << ch;
        }
    }
    let all_ch = mode_ch[0] | mode_ch[1];
    if all_ch == 0 {
        return Ok(());
    }

    setup_tat(m, t, step, all_ch, desc, 12)?;
    let lanes = usize::from(t.lanes);
    let mut cur = if desc.step > 0 { start } else { stop };
    let limit = if desc.step > 0 { stop } else { start };
    let mut best = [[cur - desc.step; 9]; 2];
    let mut baseline = [[[[0x500u16; 2]; 4]; 9]; 2];
    let mut done = [0u16; 2];
    const PI_OFFSETS: [i32; 2] = [-7, 7];

    let mut first = true;
    loop {
        for ch in t.channels().filter(|&c| all_ch & (1 << c) != 0) {
            let units = if desc.per_byte { lanes } else { 1 };
            for b in 0..units {
                set_ta(m, s, ch, desc.param, cur, b, false);
            }
        }
        let mut step_fail = [0u16; 2];
        for (mode, &chmask) in mode_ch.iter().enumerate() {
            if chmask == 0 {
                continue;
            }
            let snap = PiSnapshot::capture(m, chmask);
            for (oi, &poff) in PI_OFFSETS.iter().enumerate() {
                let jedec_fail = shift_clk_skew(m, t, s, mrs, pin, &snap, chmask, poff, mode)?;
                if jedec_fail & chmask != 0 {
                    for ch in t
                        .channels()
                        .filter(|&c| (jedec_fail & chmask) & (1 << c) != 0)
                    {
                        step_fail[ch] |= (1u16 << lanes) - 1;
                    }
                }
                let active = chmask & !jedec_fail;
                if active == 0 {
                    continue;
                }
                program_log2phys(m, t, active, mode);
                for (pi, &(mp, lp)) in params.iter().enumerate() {
                    let min_lim = limits.value(lp, LimitKind::Upm, t, ult, s.bdw);
                    measure_byte(
                        m,
                        t,
                        s,
                        active,
                        0,
                        None,
                        mp,
                        desc.pattern,
                        true,
                        mp.max_step(),
                        margins,
                    )?;
                    for ch in t.channels().filter(|&c| active & (1 << c) != 0) {
                        for b in 0..lanes {
                            let [l, r] = margins[0][ch][b];
                            let sc = score_margin(l, r, mp);
                            if sc < min_lim {
                                step_fail[ch] |= 1 << b;
                            } else if first {
                                baseline[ch][b][pi][oi] = baseline[ch][b][pi][oi].min(sc);
                            } else if u32::from(sc)
                                < (u32::from(baseline[ch][b][pi][oi]) * 80) / 100
                            {
                                step_fail[ch] |= 1 << b;
                            }
                        }
                    }
                }
            }
            snap.restore(m, t, s, chmask);
            ddr3::sync_io(m)?;
            let failed = ddr3::reset_and_program(m, t, mrs, true, pin)?;
            if failed & chmask != 0 {
                return Err(Error::Reut);
            }
        }

        // Only accept cur for lanes that passed every margin and PI offset.
        let mut any_active = false;
        for ch in t.channels().filter(|&c| all_ch & (1 << c) != 0) {
            done[ch] |= step_fail[ch];
            for b in 0..lanes {
                if done[ch] & (1 << b) == 0 {
                    best[ch][b] = cur;
                    any_active = true;
                }
            }
        }
        if !any_active || cur == limit {
            break;
        }
        first = false;
        cur += desc.step;
    }

    for ch in t.channels().filter(|&c| all_ch & (1 << c) != 0) {
        if desc.per_byte {
            for b in 0..lanes {
                set_ta(m, s, ch, desc.param, best[ch][b] + desc.guard, b, true);
            }
        } else {
            let chosen = best[ch][..lanes]
                .iter()
                .copied()
                .reduce(|a, b| if desc.step > 0 { a.min(b) } else { a.max(b) })
                .unwrap_or(start)
                + desc.guard;
            set_ta(m, s, ch, desc.param, chosen, 0, true);
        }
    }
    Ok(())
}

/// Optimize roundtrip/IO latency per rank and equalize across ranks (`OPTRT`).
#[expect(
    clippy::too_many_arguments,
    reason = "explicit hardware optimization context"
)]
pub fn optimize_roundtrip(
    m: MchBar,
    t: &Topology,
    step: Stepping,
    ult: bool,
    s: &mut TrainingState,
    mrs: &ModeRegisters,
    pin: &mut ResetPin<'_>,
    limits: &MarginLimits,
    margins: &mut EyeMargins,
) -> Result<(), Error> {
    let lanes = usize::from(t.lanes);
    let min_lim = limits.value(LimitParam::RdT, LimitKind::Upm, t, ult, s.bdw);
    for r in 0..4 {
        let mut min_io = 15u8;
        let mut max_rt = 0u8;
        IoTest {
            commands: Commands::WriteRead,
            cachelines: 4,
            loops: 10,
            address: Address {
                rank: Axis {
                    start: 0,
                    stop: 7,
                    rate: 0,
                    inc: 1,
                    wrap: false,
                },
                col: Axis {
                    start: 0,
                    stop: 1023,
                    rate: 0,
                    inc: 1,
                    wrap: false,
                },
                ..Address::default()
            },
            stop_on_error: 0,
            wdb_start: 0,
            wdb_stop: 7,
            wdb_rate: 16,
            pattern: Pattern::Basic,
            en_cadb: false,
            wait: 14,
        }
        .setup(m, t, step, t.channels().fold(0, |a, c| a | (1 << c)))?;
        let mut chanmask = 0u8;
        let mut orig_rt = [0u8; 2];
        for ch in 0..2 {
            let want = if t.rankmap[ch] & (1 << r) != 0 {
                1 << r
            } else {
                0
            };
            let sel = select_ranks(m, t, ch, want);
            if sel != 0 {
                chanmask |= sel;
                let rt = m.read8(mc(0x4024 + r as u32, ch));
                orig_rt[ch] = rt;
                min_io = min_io.min(((m.read32(mc(0x4028, ch)) >> (4 * r)) & 0xf) as u8);
                max_rt = max_rt.max(rt);
            }
        }
        if chanmask == 0 {
            continue;
        }
        let lo = max_rt.saturating_sub(min_io);
        // Keep each channel's own trained RT until a candidate passes.
        let mut best = orig_rt;
        let mut done = [false; 2];
        let mut baseline = [[0u16; 9]; 2];
        let mut first = [true; 2];
        let snap = PiSnapshot::capture(m, chanmask);

        for rt in (lo..=max_rt).rev() {
            let mut applied = 0u8;
            for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
                if done[ch] {
                    continue;
                }
                if set_rt_io(m, ch, 1 << r, rt) {
                    applied |= 1 << ch;
                } else if rt <= orig_rt[ch] {
                    done[ch] = true;
                }
            }
            if applied == 0 {
                continue;
            }
            let jedec_fail = shift_ca_all(m, t, s, mrs, pin, &snap, applied, 1 << r, 25)?;
            let active = applied & !jedec_fail;
            for ch in 0..2 {
                let want = if active & (1 << ch) != 0 { 1 << r } else { 0 };
                let _ = select_ranks(m, t, ch, want);
            }
            if active != 0 {
                measure_byte(
                    m,
                    t,
                    s,
                    active,
                    r,
                    Some(r),
                    Param::RdT,
                    Pattern::Basic,
                    true,
                    Param::RdT.max_step(),
                    margins,
                )?;
            }
            snap.restore(m, t, s, applied);
            ddr3::sync_io(m)?;
            let failed = ddr3::reset_and_program(m, t, mrs, true, pin)?;
            if failed & applied != 0 {
                return Err(Error::Reut);
            }
            let mut any = false;
            for ch in t.channels().filter(|&c| applied & (1 << c) != 0) {
                if jedec_fail & (1 << ch) != 0 {
                    done[ch] = true;
                    continue;
                }
                let ok = (0..lanes).all(|b| {
                    let [l, hi] = margins[r][ch][b];
                    let sc = score_margin(l, hi, Param::RdT);
                    if first[ch] {
                        baseline[ch][b] = sc;
                        sc >= min_lim
                    } else {
                        sc >= min_lim && u32::from(sc) >= (u32::from(baseline[ch][b]) * 90) / 100
                    }
                });
                first[ch] = false;
                if ok {
                    best[ch] = rt;
                    any = true;
                } else {
                    done[ch] = true;
                }
            }
            if !any {
                break;
            }
        }
        for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
            set_rt_io(m, ch, 1 << r, best[ch]);
        }
    }

    // Equalize roundtrip latency across ranks on each channel.
    for ch in t.channels() {
        let a = m.read32(mc(0x4004, ch));
        let max_trdrd = TC_BANK_RANK_A::TRDRD_DR
            .read(a)
            .max(TC_BANK_RANK_A::TRDRD_DD.read(a)) as i32;
        let max_diff = (max_trdrd * 2 - 8).max(0) as u8;
        let rt_bytes = m.read32(mc(0x4024, ch)).to_le_bytes();
        let max_rt = t
            .populated_ranks(ch)
            .map(|r| rt_bytes[r])
            .max()
            .unwrap_or(0);
        for r in t.populated_ranks(ch) {
            if max_rt.saturating_sub(rt_bytes[r]) > max_diff {
                set_rt_io(m, ch, 1 << r, max_rt - max_diff);
            }
        }
    }
    Ok(())
}

/// Turnaround timing training (`TAT`).
#[expect(
    clippy::too_many_arguments,
    reason = "explicit hardware training context"
)]
pub fn train_turnaround(
    m: MchBar,
    t: &Topology,
    c: Clock,
    step: Stepping,
    ult: bool,
    s: &mut TrainingState,
    mrs: &ModeRegisters,
    pin: &mut ResetPin<'_>,
    limits: &MarginLimits,
    margins: &mut EyeMargins,
) -> Result<(), Error> {
    const M_RW: [(Param, LimitParam); 4] = [
        (Param::RdV, LimitParam::RdV),
        (Param::RdT, LimitParam::RdT),
        (Param::WrV, LimitParam::WrV),
        (Param::WrT, LimitParam::WrT),
    ];
    const M_RD: [(Param, LimitParam); 2] =
        [(Param::RdV, LimitParam::RdV), (Param::RdT, LimitParam::RdT)];
    const M_WR: [(Param, LimitParam); 2] =
        [(Param::WrV, LimitParam::WrV), (Param::WrT, LimitParam::WrT)];

    init_odt_sa(m, t, c, s, 1);
    let has_2dpc = t.channels().any(|ch| t.dpc[ch] == 2);
    let has_2r = t.channels().any(|ch| {
        let rm = t.rankmap[ch];
        rm & 0xc == 0xc || rm & 3 == 3
    });
    let twrrd_cur = t.channels().next().map_or(0, |ch| {
        TC_BANK_RANK_B::TWRRD_DR.read(m.read32(mc(0x4008, ch))) as i8
    });

    struct Sweep<'a> {
        enabled: bool,
        idx: usize,
        params: &'a [(Param, LimitParam)],
        start: i8,
        stop: i8,
    }
    let schedule = [
        Sweep {
            enabled: true,
            idx: 0,
            params: &M_RD,
            start: 0,
            stop: 3,
        },
        Sweep {
            enabled: true,
            idx: 1,
            params: &M_RD,
            start: -2,
            stop: 0,
        },
        Sweep {
            enabled: has_2dpc,
            idx: 3,
            params: &M_RD,
            start: 6,
            stop: 7,
        },
        Sweep {
            enabled: has_2dpc,
            idx: 5,
            params: &M_WR,
            start: 7,
            stop: 8,
        },
        Sweep {
            enabled: has_2dpc,
            idx: 7,
            params: &M_RW,
            start: twrrd_cur - 1,
            stop: twrrd_cur + 1,
        },
        Sweep {
            enabled: has_2r,
            idx: 2,
            params: &M_RD,
            start: 6,
            stop: 7,
        },
        Sweep {
            enabled: has_2r,
            idx: 4,
            params: &M_WR,
            start: 7,
            stop: 8,
        },
        Sweep {
            enabled: has_2r,
            idx: 6,
            params: &M_RW,
            start: twrrd_cur - 1,
            stop: twrrd_cur + 1,
        },
    ];
    for sw in schedule {
        if !sw.enabled {
            continue;
        }
        sweep_tat(
            m,
            t,
            step,
            ult,
            s,
            mrs,
            pin,
            limits,
            margins,
            &TAT_DESCS[sw.idx],
            sw.params,
            sw.start,
            sw.stop,
        )?;
    }
    Ok(())
}
