//! 2D command voltage, data voltage, and data timing centering.
//! Commits temporary first-axis offsets into `s.offset` when sweeping the
//! orthogonal read axis so both fields stay intact in `DDR_DATA_OFFSET_TRAIN`.

use super::{
    ber_margin::{byte_min, channel_min, measure_bit, measure_byte, measure_channel},
    centering::EyeMargins,
    change_margin::{Margin, Param, RegFile, Target, set_rx, set_tx, update_vref},
    configure_mc::{TrainingState, write_rx_offset_vdq},
    ddr3::{self, ModeRegisters, ResetPin},
    spd::Topology,
    testing_io::{IoTest, Pattern, Profile, Stepping, select_ranks},
    *,
};
use DDR_DATA_RX_TRAIN_RANK as rx;
use DDR_DATA_TX_TRAIN_RANK as tx;

const MAX_TIME_SCALE: i32 = 12;
const MAX_V_SCALE: i32 = 24;
const NUM_2D_TIME_POINTS: usize = 3;
const NUM_VREF_POINTS: usize = 7;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RdvcPass {
    Pass1d,
    Pass2d,
}

fn sign_i32(v: i32) -> i32 {
    if v < 0 { -1 } else { 1 }
}

/// Center CA Vref (`CMDVC`) using CADB pattern sweeps.
pub fn train_command_voltage(
    m: MchBar,
    t: &Topology,
    step: Stepping,
    s: &mut TrainingState,
    mrs: &ModeRegisters,
    pin: &mut ResetPin<'_>,
    margins: &mut EyeMargins,
) -> Result<(), Error> {
    // Setup CADB before selecting ranks so SEQ_ADDR_WRAP reflects rank count.
    IoTest {
        stop_on_error: 0,
        ..Profile::Cadb.io_test()
    }
    .setup(m, t, step, t.channel_mask())?;
    let mut chanmask = 0u8;
    for ch in 0..2 {
        chanmask |= select_ranks(m, t, ch, t.rankmap[ch]);
    }
    if chanmask == 0 {
        return Ok(());
    }

    let mut left = u16::MAX;
    let mut right = u16::MAX;
    if s.bdw {
        for r in 0..4 {
            let mut rmask = 0u8;
            for ch in 0..2 {
                let want = if t.rankmap[ch] & (1 << r) != 0 {
                    1 << r
                } else {
                    0
                };
                rmask |= select_ranks(m, t, ch, want);
            }
            if rmask == 0 {
                continue;
            }
            measure_channel(
                m,
                t,
                s,
                Some((mrs, pin)),
                rmask,
                r,
                Param::CmdV,
                Pattern::Cadb,
                false,
                Param::CmdV.max_step(),
                margins,
            )?;
            for ch in t.channels().filter(|&c| rmask & (1 << c) != 0) {
                left = left.min(margins[r][ch][0][0]);
                right = right.min(margins[r][ch][0][1]);
            }
        }
        for ch in 0..2 {
            select_ranks(m, t, ch, t.rankmap[ch]);
        }
    } else {
        measure_channel(
            m,
            t,
            s,
            Some((mrs, pin)),
            chanmask,
            0,
            Param::CmdV,
            Pattern::Cadb,
            false,
            Param::CmdV.max_step(),
            margins,
        )?;
        for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
            left = left.min(margins[0][ch][0][0]);
            right = right.min(margins[0][ch][0][1]);
        }
    }

    if left != u16::MAX && right != u16::MAX && (left != 0 || right != 0) {
        let shift = (i32::from(right) - i32::from(left)) / 2;
        fstart_log::debug!("CMDVC: left={} right={} shift={}", left, right, shift);
        update_vref(m, s, 2, shift / 10, true, true)?;
        ddr3::sync_io(m)?;
        if ddr3::reset_and_program(m, t, mrs, true, pin)? & chanmask != 0 {
            return Err(Error::Reut);
        }
        for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
            for r in t.populated_ranks(ch) {
                margins[r][ch][0] = [
                    (i32::from(left) + shift).max(0) as u16,
                    (i32::from(right) - shift).max(0) as u16,
                ];
            }
        }
    }
    for ch in 0..2 {
        m.write8(mc(0x4198, ch), 0);
    }
    Ok(())
}

/// 2D write voltage centering (`WRVC2D`).
pub fn train_write_voltage_2d(
    m: MchBar,
    t: &Topology,
    step: Stepping,
    s: &mut TrainingState,
    wr_t: &mut EyeMargins,
    wr_v: &mut EyeMargins,
) -> Result<(), Error> {
    const TIME_POINTS: [i32; NUM_2D_TIME_POINTS] = [-4, 0, 4];
    IoTest {
        loops: 17,
        ..Profile::Basic.io_test()
    }
    .setup(m, t, step, t.channel_mask())?;
    let mut chanmask = 0u8;
    for ch in 0..2 {
        chanmask |= select_ranks(m, t, ch, t.rankmap[ch]);
    }
    if chanmask == 0 {
        return Ok(());
    }
    channel_min(t, wr_t);
    channel_min(t, wr_v);
    let mut time_scale = [MAX_TIME_SCALE; 2];
    for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
        let [l, r] = wr_t[0][ch][0];
        let sc = i32::from(l + r) / 20;
        time_scale[ch] = if sc == 0 || sc > MAX_TIME_SCALE {
            MAX_TIME_SCALE
        } else {
            sc
        };
    }

    let lanes = usize::from(t.lanes);
    let mut center_sum = [0i32; 2];
    for &tp in &TIME_POINTS {
        for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
            let t_off = (tp * time_scale[ch]) / MAX_TIME_SCALE;
            for b in 0..lanes {
                Margin {
                    param: Param::WrT,
                    target: Target::Lane(ch, b),
                    rank: 0,
                    regfile: RegFile::Start,
                    commit: false,
                }
                .apply(m, t, s, t_off)?;
            }
        }
        measure_channel(
            m,
            t,
            s,
            None,
            chanmask,
            0,
            Param::WrV,
            Pattern::Basic,
            true,
            Param::WrV.max_step(),
            wr_v,
        )?;
        for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
            let [l, r] = wr_v[0][ch][0];
            center_sum[ch] += i32::from(r) - i32::from(l);
        }
    }

    let sum_w = NUM_2D_TIME_POINTS as i32;
    for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
        let shift = (center_sum[ch] + sign_i32(center_sum[ch]) * sum_w * 10) / (sum_w * 20);
        fstart_log::debug!("WRVC2D ch{}: shift={}", ch, shift);
        update_vref(m, s, ch, shift, true, true)?;
        let [l, r] = wr_v[0][ch][0];
        wr_v[0][ch][0] = [
            (i32::from(l) + shift * 10).clamp(0, 540) as u16,
            (i32::from(r) - shift * 10).clamp(0, 540) as u16,
        ];
    }
    Margin {
        param: Param::WrT,
        target: Target::All,
        rank: 0,
        regfile: RegFile::Current,
        commit: false,
    }
    .apply(m, t, s, 0)?;
    Ok(())
}

fn reset_per_bit_rdv(m: MchBar, t: &Topology, s: &mut TrainingState, chanmask: u8) {
    let lanes = usize::from(t.lanes);
    for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
        if s.bdw {
            for r in t.populated_ranks(ch) {
                for b in 0..lanes {
                    s.vref_bit[ch][r][b] = 0x8888_8888;
                    m.write32(super::configure_mc::io(0x50, ch, r, b), 0x8888_8888);
                }
            }
        } else {
            // Haswell RX_OFFSET_VDQ is shared per byte and always indexed at rank 0.
            for b in 0..lanes {
                s.vref_bit[ch][0][b] = 0x8888_8888;
                write_rx_offset_vdq(m, false, ch, b, 0x8888_8888);
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "matches hardware RdVC pass inputs"
)]
fn rdvc_pass(
    m: MchBar,
    t: &Topology,
    step: Stepping,
    s: &mut TrainingState,
    pass: RdvcPass,
    en_per_bit: bool,
    rd_t: &mut EyeMargins,
    rd_v: &mut EyeMargins,
) -> Result<(), Error> {
    const TIME_POINTS: [i32; NUM_2D_TIME_POINTS] = [0, -8, 8];
    let en_2d = pass == RdvcPass::Pass2d;
    let sum_w = if en_2d { NUM_2D_TIME_POINTS as i32 } else { 1 };
    let lanes = usize::from(t.lanes);

    IoTest {
        // Stop once every lane has failed.
        stop_on_error: 2,
        ..Profile::Basic.io_test()
    }
    .setup(m, t, step, t.channel_mask())?;
    let mut chanmask = 0u8;
    for ch in 0..2 {
        chanmask |= select_ranks(m, t, ch, t.rankmap[ch]);
    }
    if chanmask == 0 {
        return Ok(());
    }
    if en_per_bit {
        reset_per_bit_rdv(m, t, s, chanmask);
    }

    byte_min(t, rd_t);
    byte_min(t, rd_v);
    let mut time_scale = [[1i32; 9]; 2];
    if en_2d {
        for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
            for b in 0..lanes {
                let [l, r] = rd_t[0][ch][b];
                let sc = i32::from(l + r) / 20;
                time_scale[ch][b] = if sc == 0 || sc > MAX_TIME_SCALE {
                    MAX_TIME_SCALE
                } else {
                    sc
                };
            }
        }
    }

    let mut eye_shape = [[[[0u16; 2]; 9]; 2]; NUM_2D_TIME_POINTS];
    let mut center_sum = [[0i32; 9]; 2];
    for (ti, &tp) in TIME_POINTS.iter().enumerate() {
        for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
            for b in 0..lanes {
                let t_off = (tp * time_scale[ch][b]) / MAX_TIME_SCALE;
                // Commit RdT offset so subsequent RdV writes preserve rx_dqs.
                Margin {
                    param: Param::RdT,
                    target: Target::Lane(ch, b),
                    rank: 0,
                    regfile: RegFile::Current,
                    commit: true,
                }
                .apply(m, t, s, t_off)?;
            }
        }
        measure_byte(
            m,
            t,
            s,
            chanmask,
            0,
            None,
            Param::RdV,
            Pattern::Basic,
            true,
            Param::RdV.max_step(),
            rd_v,
        )?;
        for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
            for b in 0..lanes {
                let [l, r] = rd_v[0][ch][b];
                center_sum[ch][b] += i32::from(r) - i32::from(l);
                eye_shape[ti][ch][b] = [l, r];
            }
        }
        if !en_2d {
            break;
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

    for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
        for b in 0..lanes {
            let shift =
                (center_sum[ch][b] + sign_i32(center_sum[ch][b]) * sum_w * 10) / (sum_w * 20);
            for r in t.populated_ranks(ch) {
                let word = &mut s.rx[ch][r][b];
                let old = ((rx::VREF.read(*word) << 26) as i32) >> 26;
                *word = rx::VREF
                    .val((old + shift / 2).clamp(-32, 31) as u32)
                    .modify(*word);
                set_rx(m, s.bdw, ch, r, b, *word);
            }
            for shape in eye_shape.iter_mut() {
                let [l, r] = shape[ch][b];
                shape[ch][b] = [
                    (i32::from(l) + shift * 10).clamp(0, 540) as u16,
                    (i32::from(r) - shift * 10).clamp(0, 540) as u16,
                ];
                if !en_2d {
                    break;
                }
            }
            rd_v[0][ch][b] = eye_shape[0][ch][b];
        }
    }

    // Broadwell resets RX_OFFSET_VDQ above but skips per-bit RdV training.
    if en_per_bit && !s.bdw {
        for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
            m.write32(
                mc(0x4098, ch),
                (REUT_ERR_CTL::SELECTIVE_ERR_ENABLE_CACHELINE.val(0xff)
                    + REUT_ERR_CTL::SELECTIVE_ERR_ENABLE_CHUNK.val(0xff)
                    + REUT_ERR_CTL::STOP_ON_ERROR_CONTROL.val(3)
                    + REUT_ERR_CTL::STOP_ON_NTH_ERROR.val(1))
                .value,
            );
        }
        // Haswell RX_OFFSET_VDQ is shared across all ranks on a channel and
        // indexed at rank 0 (matching H:+0x337a).
        let mut rmask = 0u8;
        for ch in 0..2 {
            let want = if chanmask & (1 << ch) != 0 {
                t.rankmap[ch]
            } else {
                0
            };
            rmask |= select_ranks(m, t, ch, want);
        }
        if rmask != 0 {
            let mut sum_bit = [[[0i32; 8]; 9]; 2];
            for (ti, &tp) in TIME_POINTS.iter().enumerate() {
                let mut mbit = [[[[8u8; 2]; 8]; 9]; 2];
                for ch in t.channels().filter(|&c| rmask & (1 << c) != 0) {
                    for b in 0..lanes {
                        let t_off = (tp * time_scale[ch][b]) / MAX_TIME_SCALE;
                        Margin {
                            param: Param::RdT,
                            target: Target::Lane(ch, b),
                            rank: 0,
                            regfile: RegFile::Start,
                            commit: true,
                        }
                        .apply(m, t, s, t_off)?;
                    }
                }
                measure_bit(
                    m,
                    t,
                    s,
                    rmask,
                    0,
                    Param::RdVBit,
                    Pattern::Basic,
                    &eye_shape[ti],
                    15,
                    &mut mbit,
                )?;
                for ch in t.channels().filter(|&c| rmask & (1 << c) != 0) {
                    for b in 0..lanes {
                        for bit in 0..8 {
                            let [l, hi] = mbit[ch][b][bit];
                            sum_bit[ch][b][bit] += i32::from(l) + i32::from(hi) - 16;
                        }
                    }
                }
                if !en_2d {
                    break;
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
            for ch in t.channels().filter(|&c| rmask & (1 << c) != 0) {
                for b in 0..lanes {
                    let mut packed = 0u32;
                    for bit in 0..8 {
                        let sb = sum_bit[ch][b][bit];
                        let delta = (sb + sign_i32(sb) * sum_w) / (sum_w * 2);
                        let base = ((s.vref_bit[ch][0][b] >> (4 * bit)) & 0xf) as i32;
                        let val = (base + delta).clamp(0, 15) as u32;
                        packed |= val << (4 * bit);
                    }
                    s.vref_bit[ch][0][b] = packed;
                    Margin {
                        param: Param::RdVBit,
                        target: Target::Lane(ch, b),
                        rank: 0,
                        regfile: RegFile::Current,
                        commit: false,
                    }
                    .apply(m, t, s, packed as i32)?;
                }
            }
        }
        for ch in t.channels().filter(|&c| chanmask & (1 << c) != 0) {
            m.write32(
                mc(0x4098, ch),
                (REUT_ERR_CTL::SELECTIVE_ERR_ENABLE_CACHELINE.val(0xff)
                    + REUT_ERR_CTL::SELECTIVE_ERR_ENABLE_CHUNK.val(0xff)
                    + REUT_ERR_CTL::STOP_ON_ERROR_CONTROL.val(0)
                    + REUT_ERR_CTL::STOP_ON_NTH_ERROR.val(1))
                .value,
            );
            select_ranks(m, t, ch, t.rankmap[ch]);
        }
    }
    Ok(())
}

/// Center the read voltage of each lane at the trained timing only.
pub fn center_read_voltage(
    m: MchBar,
    t: &Topology,
    step: Stepping,
    s: &mut TrainingState,
    rd_t: &mut EyeMargins,
    rd_v: &mut EyeMargins,
) -> Result<(), Error> {
    rdvc_pass(m, t, step, s, RdvcPass::Pass1d, false, rd_t, rd_v)
}

/// 2D read voltage centering (`RDVC2D`): 1D pass with per-bit reset, then 2D pass.
pub fn train_read_voltage_2d(
    m: MchBar,
    t: &Topology,
    step: Stepping,
    s: &mut TrainingState,
    rd_t: &mut EyeMargins,
    rd_v: &mut EyeMargins,
) -> Result<(), Error> {
    rdvc_pass(m, t, step, s, RdvcPass::Pass1d, true, rd_t, rd_v)?;
    rdvc_pass(m, t, step, s, RdvcPass::Pass2d, false, rd_t, rd_v)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Read,
    Write,
}

/// Data timing centering (`WRTC2D` / `RDTC2D`).
pub struct TimeCentering {
    pub direction: Direction,
    pub channels: u8,
    pub log_loops: u32,
    /// Deskew the bits of each lane first.
    pub per_bit: bool,
    /// Center the read strobe edges separately.
    pub duty_cycle: bool,
    /// Weigh the eye at several voltages.
    pub two_d: bool,
}
impl TimeCentering {
    pub const fn new(direction: Direction) -> Self {
        Self {
            direction,
            channels: 3,
            log_loops: 15,
            per_bit: false,
            duty_cycle: false,
            two_d: false,
        }
    }

    pub fn train(
        self,
        m: MchBar,
        t: &Topology,
        step: Stepping,
        s: &mut TrainingState,
        margins: &mut EyeMargins,
    ) -> Result<(), Error> {
        let Self {
            direction,
            channels,
            log_loops,
            per_bit: en_per_bit,
            duty_cycle: en_duty_cycle,
            two_d: en_2d,
        } = self;
        const VREF_PTS: [i32; NUM_VREF_POINTS] = [0, -6, -12, -18, 6, 12, 18];
        const EH_W: [i32; NUM_VREF_POINTS] = [6, 2, 1, 0, 2, 1, 0];
        const EW_W: [i32; NUM_VREF_POINTS] = [0, 1, 2, 3, 1, 2, 3];

        let (param, param_v, param_b) = match direction {
            Direction::Read => (Param::RdT, Param::RdV, Param::RdTBit),
            Direction::Write => (Param::WrT, Param::WrV, Param::WrTBit),
        };
        let duty = en_duty_cycle && param == Param::RdT;
        let strobes = if duty { 2usize } else { 1usize };
        let lanes = usize::from(t.lanes);

        IoTest {
            loops: Pattern::ReadTurn.split_loops(log_loops),
            ..Profile::Basic.io_test()
        }
        .setup(m, t, step, t.channel_mask())?;
        for r in 0..4 {
            let mut rmask = 0u8;
            for ch in 0..2 {
                let ranks = if channels & (1 << ch) != 0 { 1 << r } else { 0 };
                rmask |= select_ranks(m, t, ch, ranks);
            }
            if rmask == 0 {
                continue;
            }
            if en_per_bit {
                // Start per-bit deskew centered at 8 before byte centering.
                Margin {
                    param: param_b,
                    target: Target::All,
                    rank: r,
                    regfile: RegFile::Current,
                    commit: false,
                }
                .apply(m, t, s, 0x8888_8888u32 as i32)?;
                for ch in t.channels().filter(|&c| rmask & (1 << c) != 0) {
                    for b in 0..lanes {
                        let slot = if param == Param::RdT {
                            &mut s.rx_bit[ch][r][b]
                        } else {
                            &mut s.tx_bit[ch][r][b]
                        };
                        *slot = 0x8888_8888;
                    }
                }
            }
            // One point needs no weights and no voltage scale.
            let mut eh = [[1i32; 9]; 2];
            let mut ew = [[0i32; 9]; 2];
            let mut v_scale = [[MAX_V_SCALE; 9]; 2];
            if en_2d {
                measure_byte(
                    m,
                    t,
                    s,
                    rmask,
                    r,
                    Some(r),
                    param_v,
                    Pattern::ReadTurn,
                    true,
                    param_v.max_step(),
                    margins,
                )?;
                for ch in t.channels().filter(|&c| rmask & (1 << c) != 0) {
                    let mut min_vs = MAX_V_SCALE;
                    for b in 0..lanes {
                        let [l, hi] = margins[r][ch][b];
                        eh[ch][b] = i32::from(l + hi) / 10;
                        let vs = (eh[ch][b] / 2).clamp(1, MAX_V_SCALE);
                        v_scale[ch][b] = vs;
                        min_vs = min_vs.min(vs);
                    }
                    if param_v == Param::WrV {
                        v_scale[ch][..lanes].fill(min_vs);
                    }
                }
            }

            let mut eye_shape = [[[[0u16; 2]; 9]; 2]; NUM_VREF_POINTS];
            let mut c_sum = [[[0i32; 9]; 2]; 2];
            let mut w_sum = [[[0i32; 9]; 2]; 2];
            let mut rx_shift = [[0i32; 9]; 2];
            for st in 0..strobes {
                if duty {
                    let chunk = if st == 0 { 0x55 } else { 0xaa };
                    for ch in t.channels().filter(|&c| rmask & (1 << c) != 0) {
                        m.write32(
                            mc(0x4098, ch),
                            REUT_ERR_CTL::SELECTIVE_ERR_ENABLE_CHUNK
                                .val(chunk)
                                .modify(m.read32(mc(0x4098, ch))),
                        );
                    }
                }
                for (vi, &vp) in VREF_PTS.iter().enumerate() {
                    for ch in t.channels().filter(|&c| rmask & (1 << c) != 0) {
                        for b in 0..lanes {
                            let v_off = (vp * v_scale[ch][b]) / MAX_V_SCALE;
                            // Preserve RdV inside s.offset while sweeping RdT.
                            Margin {
                                param: param_v,
                                target: Target::Lane(ch, b),
                                rank: r,
                                regfile: RegFile::Rank,
                                commit: param_v == Param::RdV,
                            }
                            .apply(m, t, s, v_off)?;
                            if param_v == Param::WrV {
                                break;
                            }
                        }
                    }
                    measure_byte(
                        m,
                        t,
                        s,
                        rmask,
                        r,
                        Some(r),
                        param,
                        Pattern::ReadTurn,
                        true,
                        param.max_step(),
                        margins,
                    )?;
                    if param_v == Param::RdV {
                        Margin {
                            param: Param::RdV,
                            target: Target::All,
                            rank: r,
                            regfile: RegFile::Current,
                            commit: true,
                        }
                        .apply(m, t, s, 0)?;
                    }
                    for ch in t.channels().filter(|&c| rmask & (1 << c) != 0) {
                        for b in 0..lanes {
                            let [l, hi] = margins[r][ch][b];
                            eye_shape[vi][ch][b] = [l, hi];
                            let w = EH_W[vi] * eh[ch][b] + EW_W[vi] * ew[ch][b];
                            if vi == 0 {
                                ew[ch][b] = i32::from(l + hi) / 10;
                            }
                            c_sum[st][ch][b] += w * (i32::from(hi) - i32::from(l));
                            w_sum[st][ch][b] += w;
                        }
                    }
                    if !en_2d {
                        break;
                    }
                }
                if duty {
                    for ch in t.channels().filter(|&c| rmask & (1 << c) != 0) {
                        m.write32(
                            mc(0x4098, ch),
                            REUT_ERR_CTL::SELECTIVE_ERR_ENABLE_CHUNK
                                .val(0xff)
                                .modify(m.read32(mc(0x4098, ch))),
                        );
                    }
                }
                for ch in t.channels().filter(|&c| rmask & (1 << c) != 0) {
                    for b in 0..lanes {
                        let denom = (w_sum[st][ch][b] * 20).max(1);
                        let shift = (c_sum[st][ch][b]
                            + sign_i32(c_sum[st][ch][b]) * w_sum[st][ch][b] * 10)
                            / denom;
                        if param == Param::RdT {
                            if duty && st == 0 {
                                // Hold DQS_P shift until both strobe sweeps finish so the
                                // second sweep reads the actual hardware baseline from s.rx.
                                rx_shift[ch][b] = shift;
                            } else {
                                let word = &mut s.rx[ch][r][b];
                                let p_shift = if duty { rx_shift[ch][b] } else { shift };
                                let p =
                                    (rx::DQS_P.read(*word) as i32 + p_shift).clamp(0, 63) as u32;
                                let n = (rx::DQS_N.read(*word) as i32 + shift).clamp(0, 63) as u32;
                                *word = (rx::DQS_P.val(p) + rx::DQS_N.val(n)).modify(*word);
                                set_rx(m, s.bdw, ch, r, b, *word);
                            }
                        } else {
                            let word = &mut s.tx[ch][r][b];
                            let dq = (tx::DQ_DELAY.read(*word) as i32 + shift).clamp(0, 511) as u32;
                            *word = tx::DQ_DELAY.val(dq).modify(*word);
                            set_tx(m, s.bdw, ch, r, b, *word);
                        }
                    }
                }
            }

            if en_per_bit {
                let mut sum_bit = [[[0i32; 8]; 9]; 2];
                for (vi, &vp) in VREF_PTS.iter().enumerate() {
                    let mut mbit = [[[[8u8; 2]; 8]; 9]; 2];
                    for ch in t.channels().filter(|&c| rmask & (1 << c) != 0) {
                        for b in 0..lanes {
                            let v_off = (vp * v_scale[ch][b]) / MAX_V_SCALE;
                            Margin {
                                param: param_v,
                                target: Target::Lane(ch, b),
                                rank: r,
                                regfile: RegFile::Rank,
                                commit: param_v == Param::RdV,
                            }
                            .apply(m, t, s, v_off)?;
                            if param_v == Param::WrV {
                                break;
                            }
                        }
                    }
                    measure_bit(
                        m,
                        t,
                        s,
                        rmask,
                        r,
                        param_b,
                        Pattern::ReadTurn,
                        &eye_shape[vi],
                        15,
                        &mut mbit,
                    )?;
                    if param_v == Param::RdV {
                        Margin {
                            param: Param::RdV,
                            target: Target::All,
                            rank: r,
                            regfile: RegFile::Current,
                            commit: true,
                        }
                        .apply(m, t, s, 0)?;
                    }
                    for ch in t.channels().filter(|&c| rmask & (1 << c) != 0) {
                        for b in 0..lanes {
                            let w = EH_W[vi] * eh[ch][b] + EW_W[vi] * ew[ch][b];
                            for bit in 0..8 {
                                let [l, hi] = mbit[ch][b][bit];
                                sum_bit[ch][b][bit] += w * (i32::from(hi) + i32::from(l) - 16);
                            }
                        }
                    }
                    if !en_2d {
                        break;
                    }
                }
                for ch in t.channels().filter(|&c| rmask & (1 << c) != 0) {
                    for b in 0..lanes {
                        let denom = (w_sum[0][ch][b] * 2).max(1);
                        let mut packed = 0u32;
                        for bit in 0..8 {
                            let sb = sum_bit[ch][b][bit];
                            let delta = (sb + sign_i32(sb) * w_sum[0][ch][b]) / denom;
                            let val = (8 + delta).clamp(0, 15) as u32;
                            packed |= val << (4 * bit);
                        }
                        Margin {
                            param: param_b,
                            target: Target::Lane(ch, b),
                            rank: r,
                            regfile: RegFile::Current,
                            commit: true,
                        }
                        .apply(m, t, s, packed as i32)?;
                    }
                }
            }
        }
        Margin {
            param: param_v,
            target: Target::All,
            rank: 0,
            regfile: RegFile::Current,
            commit: param_v == Param::RdV,
        }
        .apply(m, t, s, 0)?;
        Ok(())
    }
}

/// 2D write timing centering (`WRTC2D`).
pub fn train_write_timing_2d(
    m: MchBar,
    t: &Topology,
    step: Stepping,
    s: &mut TrainingState,
    margins: &mut EyeMargins,
) -> Result<(), Error> {
    TimeCentering {
        per_bit: true,
        ..TimeCentering::new(Direction::Write)
    }
    .train(m, t, step, s, margins)?;
    TimeCentering {
        two_d: true,
        ..TimeCentering::new(Direction::Write)
    }
    .train(m, t, step, s, margins)
}

/// 2D read timing centering (`RDTC2D`).
pub fn train_read_timing_2d(
    m: MchBar,
    t: &Topology,
    step: Stepping,
    s: &mut TrainingState,
    margins: &mut EyeMargins,
) -> Result<(), Error> {
    TimeCentering {
        per_bit: true,
        ..TimeCentering::new(Direction::Read)
    }
    .train(m, t, step, s, margins)?;
    TimeCentering {
        duty_cycle: true,
        two_d: true,
        ..TimeCentering::new(Direction::Read)
    }
    .train(m, t, step, s, margins)
}
