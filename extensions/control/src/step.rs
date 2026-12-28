//! What a recording says about a control loop: the steps of the setpoint, how the measurement
//! answered each, whether it oscillates, and how well the setpoint was kept.

/// A setpoint that stands still this many samples has arrived.
const HOLD: usize = 3;
/// At most this many samples before a step give where the measurement was, and its noise.
const BEFORE: usize = 20;

/// A step of the setpoint, and what followed until the next.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    /// The first row with a new setpoint, and the row after the last that belongs to it.
    pub first: usize,
    pub end: usize,
    pub t0: f64,
    pub from: f64,
    pub to: f64,
    /// How long the setpoint took to get there.
    pub ramp_s: f64,
    /// Where the measurement was, and how much it wandered (one standard deviation).
    pub start: f64,
    pub noise: f64,
}

/// How the measurement answered a step; none for what did not happen, or not yet.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    /// Until it had moved 2 % of the way, and clear of its noise.
    pub dead_s: Option<f64>,
    /// From 10 to 90 % of the way, and when it was at 90 %.
    pub rise_s: Option<f64>,
    pub at_90_s: Option<f64>,
    /// How far past the setpoint in % of the step (0: it never was), when, and the value.
    pub overshoot: f64,
    pub peak: Option<(f64, f64)>,
    /// Until it stayed within the tolerance.
    pub settling_s: Option<f64>,
    /// The mean error over the last tenth.
    pub last_error: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Oscillation {
    pub period_s: f64,
    pub amplitude: f64,
    pub decays: bool,
}

/// How well the setpoint was kept, and what the output did for it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Kept {
    pub mean_error: f64,
    pub rms_error: f64,
    pub largest_error: f64,
    /// The share of the time within the tolerance, in %.
    pub inside: f64,
    pub seconds: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Work {
    /// The sum of every movement, up and down.
    pub travel: f64,
    pub turns: usize,
    /// The share of the time at a limit, in %.
    pub at_limit: f64,
    pub seconds: f64,
}

fn median(values: &mut [f64]) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    values.sort_by(f64::total_cmp);
    let n = values.len();
    (values[(n - 1) / 2] + values[n / 2]) / 2.
}

/// The least change of the setpoint that counts when nothing else is said: a fiftieth of what
/// the loop moved over.
pub fn least_step(sp: &[f64], pv: &[f64]) -> f64 {
    let (low, high) = sp.iter().chain(pv).filter(|v| v.is_finite()).fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), v| (l.min(*v), h.max(*v)));
    if high > low {
        (high - low) / 50.
    } else {
        f64::INFINITY
    }
}

/// The steps of the setpoint of at least `least`. A setpoint that glides through most of the
/// time until its next change is no step.
pub fn steps(times: &[f64], sp: &[f64], pv: &[f64], least: f64) -> Vec<Step> {
    let known: Vec<usize> = (0..times.len()).filter(|n| sp[*n].is_finite()).collect();
    let still = least * 1e-3;
    // First and last row of each change, and the values around it.
    let mut found: Vec<(usize, usize, f64, f64)> = Vec::new();
    let mut n = 1;
    while n < known.len() {
        if (sp[known[n]] - sp[known[n - 1]]).abs() <= still {
            n += 1;
            continue;
        }
        let first = n;
        let mut last = n;
        while n < known.len() && n - last < HOLD {
            if (sp[known[n]] - sp[known[n - 1]]).abs() > still {
                last = n;
            }
            n += 1;
        }
        n = last + 1;
        let (from, to) = (sp[known[first - 1]], sp[known[last]]);
        if (to - from).abs() >= least {
            found.push((known[first], known[last], from, to));
        }
    }
    let mut steps: Vec<Step> = Vec::new();
    for (k, &(first, last, from, to)) in found.iter().enumerate() {
        let end = found.get(k + 1).map_or(times.len(), |next| next.0);
        let ramp_s = times[last] - times[first];
        if ramp_s > (times[end - 1] - times[first]) / 4. && last > first {
            continue;
        }
        let earliest = k.checked_sub(1).map_or(0, |b| found[b].1).max(first.saturating_sub(BEFORE));
        let mut before: Vec<f64> = pv[earliest..first].iter().copied().filter(|v| v.is_finite()).collect();
        let start = median(&mut before);
        let mut away: Vec<f64> = before.iter().map(|v| (v - start).abs()).collect();
        if start.is_finite() {
            steps.push(Step { first, end, t0: times[first], from, to, ramp_s, start, noise: 1.4826 * median(&mut away) });
        }
    }
    steps
}

/// How `pv` answered `step`, settled when it stays within `tolerance`.
pub fn answer(times: &[f64], sp: &[f64], pv: &[f64], step: &Step, tolerance: f64) -> Answer {
    let rows: Vec<usize> = (step.first..step.end).filter(|n| pv[*n].is_finite()).collect();
    let mut answer = Answer { last_error: f64::NAN, ..Default::default() };
    let (Some(&newest), way) = (rows.last(), (step.to - step.from).signum()) else { return answer };
    let whole = (step.to - step.start) * way;
    let moved = |n: usize| (pv[n] - step.start) * way;
    // When it first was `level` on its way, between two samples.
    let reached = |level: f64| {
        let k = rows.iter().position(|n| moved(*n) >= level)?;
        let (now, value) = (times[rows[k]], moved(rows[k]));
        let (then, before) = k.checked_sub(1).map_or((step.t0, 0.), |b| (times[rows[b]], moved(rows[b])));
        let share = if value > before { ((level - before) / (value - before)).clamp(0., 1.) } else { 1. };
        Some(then + share * (now - then) - step.t0)
    };
    if whole > 0. {
        answer.dead_s = reached((0.02 * whole).max(3. * step.noise));
        answer.at_90_s = reached(0.9 * whole);
        answer.rise_s = answer.at_90_s.zip(reached(0.1 * whole)).map(|(late, early)| late - early);
    }
    let over = |n: usize| (pv[n] - step.to) * way;
    if let Some(peak) = rows.iter().copied().reduce(|a, b| if over(b) > over(a) { b } else { a }) {
        // Starting beyond the setpoint is no overshoot, and neither is noise.
        let arrived = rows.iter().any(|n| over(*n) <= 0. && *n < peak);
        if arrived && over(peak) > (3. * step.noise).max((step.to - step.from).abs() * 1e-3) {
            answer.overshoot = 100. * over(peak) / (step.to - step.from).abs();
            answer.peak = Some((times[peak] - step.t0, pv[peak]));
        }
    }
    let outside = |n: usize| (pv[n] - step.to).abs() > tolerance;
    let inside_from = rows.iter().rposition(|n| outside(*n)).map_or(0, |k| k + 1);
    if let Some(&row) = rows.get(inside_from) {
        let at = times[row] - step.t0;
        // Only just inside is not settled: it may be on its way through.
        if rows.len() - inside_from >= HOLD && times[newest] - times[row] >= 0.2 * at {
            answer.settling_s = Some(at);
        }
    }
    let tail = times[newest] - (times[newest] - step.t0) * 0.1;
    let last: Vec<f64> = rows.iter().filter(|n| times[**n] >= tail).map(|n| sp[*n] - pv[*n]).filter(|e| e.is_finite()).collect();
    answer.last_error = last.iter().sum::<f64>() / last.len() as f64;
    answer
}

/// The size of the error over the first `seconds` after `t0`, added up over time.
pub fn absolute_error(times: &[f64], error: &[f64], t0: f64, seconds: f64) -> f64 {
    let mut sum = 0.;
    for n in 1..times.len() {
        let (a, b) = (times[n - 1], times[n]);
        let part = b.min(t0 + seconds) - a.max(t0);
        if part > 0. && error[n - 1].is_finite() && error[n].is_finite() {
            sum += part * (error[n - 1].abs() + error[n].abs()) / 2.;
        }
    }
    sum
}

/// Whether `error` swings around its middle by more than `least`, at a steady pace. `skip`: the
/// first swing is the step itself.
pub fn oscillation(times: &[f64], error: &[f64], least: f64, skip: bool) -> Option<Oscillation> {
    let known = |n: &usize| error[*n].is_finite();
    // Where it ends up says the middle, not the way there.
    let mut late: Vec<f64> = (times.len() / 2..times.len()).filter(known).map(|n| error[n]).collect();
    let middle = median(&mut late);
    // Each swing: its side, and when it was farthest out.
    let mut swings: Vec<(f64, f64, f64)> = Vec::new();
    for n in (0..times.len()).filter(known) {
        let away = error[n] - middle;
        if away.abs() < least {
            continue;
        }
        match swings.last_mut() {
            Some((side, most, at)) if *side == away.signum() => {
                if away.abs() > *most {
                    (*most, *at) = (away.abs(), times[n]);
                }
            }
            _ => swings.push((away.signum(), away.abs(), times[n])),
        }
    }
    if skip && !swings.is_empty() {
        swings.remove(0);
    }
    if swings.len() < 4 {
        return None;
    }
    let halves: Vec<f64> = swings.windows(2).map(|w| w[1].2 - w[0].2).collect();
    let mean = halves.iter().sum::<f64>() / halves.len() as f64;
    let spread = (halves.iter().map(|h| (h - mean).powi(2)).sum::<f64>() / halves.len() as f64).sqrt();
    if mean <= 0. || spread > 0.35 * mean {
        return None;
    }
    // The last swing may not have reached its end.
    let whole = &swings[..swings.len() - 1];
    let late = &whole[whole.len() / 2..];
    let newest = times.iter().rev().find(|t| t.is_finite()).copied().unwrap_or(0.);
    Some(Oscillation {
        period_s: 2. * mean,
        amplitude: late.iter().map(|s| s.1).sum::<f64>() / late.len() as f64,
        decays: whole[whole.len() - 1].1 < 0.6 * whole[0].1 || newest - swings[swings.len() - 1].2 > 3. * mean,
    })
}

/// How long each sample counts; a hole in the recording counts for nothing.
fn weights(times: &[f64]) -> Vec<f64> {
    let gaps: Vec<f64> = times.windows(2).map(|w| w[1] - w[0]).collect();
    let usual = median(&mut gaps.clone());
    gaps.into_iter().map(|g| if g > 5. * usual { 0. } else { g }).chain(std::iter::once(0.)).collect()
}

pub fn kept(times: &[f64], sp: &[f64], pv: &[f64], tolerance: f64) -> Option<Kept> {
    let (mut sum, mut square, mut inside, mut seconds, mut largest) = (0., 0., 0., 0., 0_f64);
    for (n, w) in weights(times).into_iter().enumerate() {
        let error = sp[n] - pv[n];
        if !error.is_finite() {
            continue;
        }
        largest = largest.max(error.abs());
        seconds += w;
        sum += w * error;
        square += w * error * error;
        inside += if error.abs() <= tolerance { w } else { 0. };
    }
    (seconds > 0.).then(|| Kept { mean_error: sum / seconds, rms_error: (square / seconds).sqrt(), largest_error: largest, inside: 100. * inside / seconds, seconds })
}

/// What the output did between its limits `low` and `high`.
pub fn work(times: &[f64], out: &[f64], low: f64, high: f64) -> Option<Work> {
    let mut work = Work::default();
    let near = (high - low).abs() * 0.005;
    let mut limited = 0.;
    for (n, w) in weights(times).into_iter().enumerate().filter(|(n, _)| out[*n].is_finite()) {
        work.seconds += w;
        limited += if out[n] <= low + near || out[n] >= high - near { w } else { 0. };
        if n > 0 && out[n - 1].is_finite() {
            work.travel += (out[n] - out[n - 1]).abs();
        }
    }
    // A turn is a movement back by more than the last half per cent, so noise is not counted.
    let (mut way, mut turn) = (0., f64::NAN);
    for v in out.iter().copied().filter(|v| v.is_finite()) {
        if turn.is_nan() {
            turn = v;
        }
        if (v - turn) * way > 0. {
            turn = v;
        } else if (v - turn).abs() > near {
            work.turns += usize::from(way != 0.);
            way = (v - turn).signum();
            turn = v;
        }
    }
    (work.seconds > 0.).then(|| Work { at_limit: 100. * limited / work.seconds, ..work })
}

/// `x` and `y` with at most about `most` points: the lowest and highest of each stretch, so a
/// short peak is never lost.
pub fn thinned(x: &[f64], y: &[f64], most: usize) -> (Vec<f64>, Vec<f64>) {
    if x.len() <= most {
        return (x.to_vec(), y.to_vec());
    }
    let each = x.len().div_ceil(most / 2);
    let mut rows = Vec::with_capacity(most + 2);
    for start in (0..x.len()).step_by(each) {
        let part = start..(start + each).min(x.len());
        let known = || part.clone().filter(|n| y[*n].is_finite());
        match (known().min_by(|a, b| y[*a].total_cmp(&y[*b])), known().max_by(|a, b| y[*a].total_cmp(&y[*b]))) {
            (Some(a), Some(b)) => {
                rows.push(a.min(b));
                if a != b {
                    rows.push(a.max(b));
                }
            }
            _ => rows.push(start),
        }
    }
    if rows.last() != Some(&(x.len() - 1)) {
        rows.push(x.len() - 1);
    }
    (rows.iter().map(|n| x[*n]).collect(), rows.iter().map(|n| y[*n]).collect())
}
