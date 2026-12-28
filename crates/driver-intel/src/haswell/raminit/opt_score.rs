//! Scoring of IO settings: eye size against modelled power, with the integer
//! rounding of the reference code.

/// Resistance that stands for "not terminated" in [`bus_power`].
pub const OPEN: u16 = 0x3fff;

/// Index of the best step: the sum of all rows, each scaled by the best values
/// of the others, plus the weakest row to the power of the number of rows.
/// `guard` then moves away from it while more than 90% of that score is left.
pub fn best_step(rows: &[&[u16]], window: usize, keep_ends: bool, guard: i32) -> usize {
    let steps = rows[0].len();
    let half = window / 2;
    let smooth = |row: &[u16], i: usize| -> u64 {
        (0..window)
            .map(|k| u64::from(row[(i + k).saturating_sub(half).min(steps - 1)]))
            .sum()
    };
    let max = |row: &[u16]| (0..steps).map(|i| smooth(row, i)).max().unwrap_or(0);
    let score = |i: usize| {
        let mut sum = 0u64;
        let mut weakest = u64::MAX;
        for (r, row) in rows.iter().enumerate() {
            let value = smooth(row, i);
            weakest = weakest.min(value);
            sum += rows
                .iter()
                .enumerate()
                .filter(|&(other, _)| other != r)
                .fold(value, |acc, (_, other)| acc * max(other));
        }
        sum + weakest.pow(rows.len() as u32)
    };
    let (lo, hi) = if !keep_ends && half != 0 && window < steps {
        (1, steps - 1)
    } else {
        (0, steps)
    };
    let mut best = lo;
    let mut top = 0;
    for i in lo..hi {
        let value = score(i);
        if value > top {
            top = value;
            best = i;
        }
    }
    let mut guarded = (best as i32 + guard).clamp(lo as i32, hi as i32 - 1);
    while guarded != best as i32 && score(guarded as usize) <= top * 90 / 100 {
        guarded -= guard.signum();
    }
    guarded as usize
}

/// Best value of one eye with the limits between which power starts to count.
pub struct Headroom {
    pub best: u16,
    pub upm: u16,
    pub power: u16,
}

/// Turn raw power figures into a row comparable with the eyes. The more the
/// smallest eye exceeds its UPM limit, the more a low figure is worth. Below
/// the limit power does not count at all.
pub fn weigh_power(row: &mut [u16], scaled_best: &[u16], eyes: impl Iterator<Item = Headroom>) {
    let surplus = eyes
        .map(|e| {
            (i32::from(e.best) - i32::from(e.upm)) * 100 / (i32::from(e.power) - i32::from(e.upm))
        })
        .fold(0x7fff, i32::min);
    if surplus < 0 {
        row.fill(1);
        return;
    }
    let high = row.iter().copied().max().map_or(0, i32::from);
    let low = row.iter().copied().min().map_or(0, i32::from);
    let mean = scaled_best.iter().copied().map(i32::from).sum::<i32>() / scaled_best.len() as i32;
    let share = surplus * 65 / 100;
    let (share, extra) = (share.min(100), (share - 100).max(0));
    for value in row {
        let relative = if high == low {
            0
        } else {
            (low - i32::from(*value)) * 100 / high + 100
        };
        *value = ((relative * (share + extra) / 100 + 100 - share) * mean / 100) as u16;
    }
}

/// Power of the DDR bus as a resistive divider, 60% reads and 40% writes. Only
/// useful to compare terminations with each other.
/// `cpu_odt`, `nom` and `wr` are in ohms, `ron` is the DIMM drive strength.
pub fn bus_power(vdd_mv: u32, ron: u32, cpu_odt: u32, nom: u32, wr: u32) -> u16 {
    const CPU_RON: i32 = 30;
    const SERIES: i32 = 15;
    let parallel = |a: i32, b: i32| a * b / (a + b);
    let square_sum = |a: i32, b: i32| (a * a + b * b) as u32;
    // Power lost inside the bus, for a swing around half of VDD.
    let load = |swing: i32, rtt: i32| {
        (((swing * swing) as u32 / 1000 * 54_000 / 1_000_000)
            * ((rtt * 1000) as u32 / (rtt + 30) as u32))
            / 1000
    };
    let vdd = vdd_mv as i32;
    let half = vdd / 2;
    let [ron, cpu_odt, nom, wr] = [ron, cpu_odt, nom, wr].map(|r| r as i32);
    let nom_leg = nom + SERIES;
    let wr_leg = wr + SERIES;
    let heat = |current: i32, ohms: i32| (current * current * ohms) as u32 / 100;

    // Read: the DIMM drives into the CPU ODT and the other DIMM's RTT_NOM.
    let rtt = parallel(cpu_odt, nom_leg);
    let source = ron + SERIES;
    let current = half / (source + rtt);
    let drop = current * source;
    let pad = vdd - drop;
    let read_odt = square_sum(pad, drop) / (cpu_odt * 200) as u32;
    let read_load = load(pad * 2 - vdd, rtt);
    let nom_current = (pad - half) / nom_leg;
    let at_dimm = pad - nom_current * SERIES;
    let read_dimm = square_sum(vdd - at_dimm, at_dimm) / (nom * 200) as u32
        + heat(nom_current, SERIES)
        + heat(current, source);

    // Write: the CPU drives into RTT_WR and the other DIMM's RTT_NOM.
    let rtt = parallel(nom_leg, wr_leg);
    let current = half / (rtt + CPU_RON);
    let pad = vdd - current * CPU_RON;
    let write_cpu = heat(current, CPU_RON);
    let write_load = load(pad * 2 - vdd, rtt);
    let terminated = |leg: i32, ohms: i32| {
        let current = (pad - half) / leg;
        let at_dimm = pad - current * SERIES;
        square_sum(vdd - at_dimm, at_dimm) / (ohms * 200) as u32 + heat(current, SERIES)
    };
    let write_dimm = terminated(nom_leg, nom) + terminated(wr_leg, wr);

    ((((read_load + read_dimm + read_odt) * 60 + (write_cpu + write_load + write_dimm) * 40)
        & 0xffff)
        / 100) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    const READ_LIMITS: [(u16, u16); 2] = [(400, 520), (240, 320)];
    const WRITE_LIMITS: [(u16, u16); 2] = [(400, 520), (220, 280)];

    /// `weight` is what the timing row was multiplied with.
    fn weighed<const N: usize>(
        mut power: [u16; N],
        voltage: [u16; N],
        timing: [u16; N],
        weight: u16,
        limits: [(u16, u16); 2],
    ) -> [u16; N] {
        let best = [voltage, timing].map(|row| row.into_iter().max().unwrap());
        let eyes = [best[0], best[1] / weight].into_iter().zip(limits);
        let eyes = eyes.map(|(best, (upm, power))| Headroom { best, upm, power });
        weigh_power(&mut power, &best, eyes);
        power
    }

    /// Decisions recorded from the Peppy reference binary.
    #[test]
    fn choices_match_reference() {
        // Drive strength, moved one step off the best point.
        let v = [
            138, 180, 220, 278, 318, 340, 380, 418, 440, 460, 482, 497, 520, 520, 520, 520, 520,
            520, 520, 520, 520, 520, 520, 497,
        ];
        let t = [
            118, 192, 232, 272, 326, 352, 358, 394, 432, 438, 474, 476, 526, 528, 530, 560, 560,
            560, 560, 560, 540, 528, 526, 490,
        ];
        let power = [
            10, 10, 10, 11, 11, 11, 11, 12, 12, 13, 13, 13, 14, 14, 14, 14, 15, 15, 15, 16, 16, 16,
            17, 17,
        ];
        let power = weighed(power, v, t, 2, WRITE_LIMITS);
        assert_eq!(
            power,
            [
                540, 540, 540, 518, 518, 518, 518, 496, 496, 475, 475, 475, 459, 459, 459, 459,
                437, 437, 437, 415, 415, 415, 394, 394,
            ]
        );
        assert_eq!(best_step(&[&v, &t, &power], 7, false, 1), 15);

        // Rx bias.
        let v = [324, 404, 475, 520, 520, 520, 520, 520];
        let t = [294, 358, 416, 456, 494, 498, 494, 456];
        let power = weighed([0, 0, 1, 1, 2, 2, 3, 3], v, t, 2, READ_LIMITS);
        assert_eq!(power, [509, 509, 493, 493, 483, 483, 473, 473]);
        assert_eq!(best_step(&[&v, &t, &power], 3, false, 0), 4);

        // Equalization inside a trial ignores power.
        let v = [428, 488, 528, 568, 608, 628, 648, 650, 668, 650, 648, 628];
        let t = [392, 434, 474, 514, 554, 592, 594, 596, 596, 596, 594, 592];
        assert_eq!(best_step(&[&v, &t], 7, false, 2), 10);

        // RTT_WR trials with equal eyes: the lowest power wins.
        let (v, t) = ([520; 3], [280; 3]);
        let power = weighed([103, 111, 125], v, t, 1, WRITE_LIMITS);
        assert_eq!(power, [400, 384, 352]);
        assert_eq!(best_step(&[&v, &t, &power], 1, true, 0), 0);

        // Eyes below the limit: power does not count.
        let (v, t) = ([20, 520], [20, 218]);
        let power = weighed([120, 125], v, t, 1, READ_LIMITS);
        assert_eq!(power, [1, 1]);
        assert_eq!(best_step(&[&v, &t, &power], 1, true, 0), 1);
    }

    #[test]
    fn bus_power_matches_reference() {
        let open = OPEN.into();
        assert_eq!(bus_power(1350, 40, 200, open, 60), 120);
        assert_eq!(bus_power(1350, 40, 100, open, 60), 125);
        assert_eq!(bus_power(1350, 40, 100, open, 120), 111);
        assert_eq!(bus_power(1350, 40, 100, open, open), 103);
    }
}
