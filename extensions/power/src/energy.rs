//! Active energy in and out, counted from every sample since the recording started. It lives as
//! long as the analysis runs; a register that must last belongs in the PLC program.
use crate::fit::{complete, to_centre, C};
use crate::over_time::{self, prefix};
use crate::{text, with_unit, Settings, I, U};
use plc_runtime_client::analysis::{Action, Fresh, Level, Line, Lines, Panel, ValueCard, Values};
use procerion_i18n::tr;

/// In or out is decided per block, not per sample: the power of one phase swings through zero
/// twice a period also when all of it goes to the load. 200 ms is whole periods at 50 and 60 Hz.
const BLOCK_S: f64 = 0.2;
/// A step longer than this many of the shortest is a hole in the recording.
const HOLE: f64 = 3.;
const KEPT: usize = 2000;
pub const RESET: &str = "reset_energy";

/// Joules and seconds.
#[derive(Clone, Debug, Default)]
pub struct Energy {
    last: Option<(f64, f64)>,
    step: Option<f64>,
    /// The energy and length of the block being filled.
    block: (f64, f64),
    taken: f64,
    given: f64,
    counted: f64,
    missed: f64,
    history: Vec<[f64; 3]>,
    /// Every so many blocks are kept.
    every: usize,
    blocks: usize,
    /// The end of the last whole block.
    until: f64,
    /// What the power was worked out from; another start over.
    from: (bool, bool, bool),
}

impl Energy {
    pub fn is_empty(&self) -> bool {
        self.history.is_empty()
    }

    pub fn reset(&mut self) {
        *self = Self { last: self.last, step: self.step, from: self.from, ..Default::default() };
    }

    pub fn take(&mut self, fresh: &Fresh, s: &Settings) {
        let from = (s.rms_channels, s.towards_source, s.lines);
        if fresh.restart || from != self.from {
            *self = Self { from, ..Default::default() };
        }
        let column = |id: &str| fresh.inputs.get(id).map(|c| c.values.as_slice());
        let (u, i) = (U.map(column), I.map(column));
        let both = |p: usize| u[p].is_some() && i[p].is_some();
        let two = |v: &[Option<&[f64]>; 3]| v.iter().flatten().count() >= 2;
        if !(if s.lines { two(&u) && two(&i) } else { (0..3).any(both) }) {
            return;
        }
        for (n, t) in fresh.times_s.iter().enumerate() {
            // Without a value the sum has none either.
            let value = |c: Option<&[f64]>| c.map(|c| C { re: c.get(n).copied().unwrap_or(f64::NAN), im: 0. });
            let power = if s.rms_channels {
                over_time::module_moment(&fresh.inputs, n, *t, s).total().map_or(f64::NAN, |p| p.re)
            } else if s.lines {
                let (u, i) = (to_centre(u.map(value)), complete(i.map(value)));
                (0..3).map(|p| u[p].zip(i[p]).map_or(f64::NAN, |(u, i)| u.re * i.re)).sum()
            } else {
                (0..3).filter(|p| both(*p)).filter_map(|p| Some(value(u[p])?.re * value(i[p])?.re)).sum::<f64>()
            };
            self.add(*t, if s.towards_source { -power } else { power });
        }
    }

    fn add(&mut self, t: f64, power: f64) {
        let Some((before, was)) = self.last.replace((t, power)) else { return };
        let dt = t - before;
        if dt <= 0. {
            return;
        }
        let step = self.step.map_or(dt, |s| s.min(dt));
        self.step = Some(step);
        let work = (power + was) / 2. * dt;
        if dt > step * HOLE || !work.is_finite() {
            self.missed += dt;
            self.close(before);
            return;
        }
        self.block.0 += work;
        self.block.1 += dt;
        if self.block.1 >= BLOCK_S - step * 0.5 {
            self.close(t);
        }
    }

    fn close(&mut self, t: f64) {
        let (work, length) = std::mem::take(&mut self.block);
        if length <= 0. {
            return;
        }
        self.counted += length;
        self.until = t;
        if work >= 0. {
            self.taken += work;
        } else {
            self.given -= work;
        }
        self.every = self.every.max(1);
        if self.blocks.is_multiple_of(self.every) {
            self.history.push([t, self.taken, self.given]);
            if self.history.len() > KEPT {
                self.every *= 2;
                let mut n = 0;
                self.history.retain(|_| {
                    n += 1;
                    n % 2 == 1
                });
            }
        }
        self.blocks += 1;
    }

    pub fn panels(&self, s: &Settings, add: &mut impl FnMut(&str, Panel)) {
        if self.is_empty() {
            let text = if s.rms_channels {
                tr("Energy is counted while recording, from the RMS values and the phase angles of the currents.")
            } else {
                tr("Energy is counted while recording, from the voltage and the current of each phase.")
            };
            for id in ["energy", "energy_total"] {
                add(id, Panel::Text { text: text.into() });
            }
            return;
        }
        // Watt hours, with one more decimal than the size needs, since a recording is short.
        let (by, k) = prefix(self.taken.max(self.given) / 3600.);
        let unit = format!("{k}Wh");
        let by = by * 3600.;
        let line = |name: &str, color: u32, total: f64, n: usize| Line {
            name: name.into(),
            color,
            value: with_unit(total / by, 3, &unit),
            x: self.history.iter().map(|h| h[0]).chain([self.until]).collect(),
            y: self.history.iter().map(|h| h[n] / by).chain([total / by]).collect(),
            ..Default::default()
        };
        let lines = vec![line(tr("Energy in"), 2, self.taken, 1), line(tr("Energy out"), 1, self.given, 2)];
        add("energy", Panel::Lines(Lines { y_name: format!("[{unit}]"), time: true, from_zero: true, lines, ..Default::default() }));
        let card = |name: &str, value: f64, hint: &str| ValueCard { name: name.into(), text: with_unit(value / by, 3, &unit), hint: hint.into(), ..Default::default() };
        let mut values = vec![
            card(tr("Energy in"), self.taken, tr("Active energy towards the load, with every harmonic the samples hold. In or out is decided every 200 ms.")),
            card(tr("Energy out"), self.given, tr("Active energy towards the source.")),
            ValueCard { name: tr("Counted").into(), text: clock(self.counted), hint: tr("Since the recording started or the counters were set to zero. They end with the recording: a register that must last belongs in the PLC program.").into(), ..Default::default() },
        ];
        if self.missed > 0. {
            values.push(ValueCard { name: tr("Not counted").into(), text: clock(self.missed), level: Level::Warning, hint: tr("Samples were lost here, or had no value.").into() });
        }
        let actions = vec![Action { id: RESET.into(), name: tr("Set to zero").into(), hint: tr("Counts from 0 from now on. The recording is not changed.").into() }];
        add("energy_total", Panel::Values(Values { values, actions }));
    }
}

fn clock(seconds: f64) -> String {
    if seconds < 60. {
        return format!("{} s", text(seconds, 1));
    }
    let whole = seconds.round() as u64;
    format!("{}:{:02}:{:02}", whole / 3600, whole / 60 % 60, whole % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use plc_runtime_client::analysis::{Analyse, Samples};

    fn feed(from_s: f64, count: usize, restart: bool, current: f64) -> Fresh {
        let times_s: Vec<f64> = (0..count).map(|n| from_s + n as f64 * 1e-3).collect();
        let wave = |peak: f64, lag: f64| times_s.iter().map(|t| peak * (std::f64::consts::TAU * 50. * t - lag).cos()).collect();
        // 230 V and 10 A, 60 degrees behind: 1150 W.
        let inputs = [("u1", wave(230. * 2_f64.sqrt(), 0.)), ("i1", wave(current * 2_f64.sqrt(), 60_f64.to_radians()))];
        Fresh { restart, inputs: inputs.into_iter().map(|(id, values)| (id.to_owned(), Samples { name: id.into(), values, ..Default::default() })).collect(), times_s }
    }

    #[test]
    fn energy_is_counted_once_across_requests_and_split_by_its_direction() {
        let s = Settings::of(&Analyse::default());
        let mut energy = Energy::default();
        for n in 0..100 {
            energy.take(&feed(n as f64 * 0.1, 100, n == 0, 10.), &s);
        }
        assert!((energy.counted - 9.8).abs() < 0.201, "{energy:?}");
        // One phase swings through zero, yet nothing goes out.
        assert!((energy.taken - 1150. * energy.counted).abs() < 20. && energy.given == 0., "{energy:?}");
        for n in 100..200 {
            energy.take(&feed(n as f64 * 0.1, 100, false, -10.), &s);
        }
        assert!((energy.given - 11500.).abs() < 350., "{energy:?}");
        assert_eq!(energy.missed, 0.);
        energy.reset();
        assert!(energy.is_empty());
        energy.take(&feed(20., 401, false, 10.), &s);
        assert!((energy.counted - 0.4).abs() < 2e-3 && energy.missed == 0., "the step since before the reset counts too");
        energy.take(&feed(0., 301, true, 10.), &s);
        assert!((energy.counted - 0.2).abs() < 2e-3);
    }

    #[test]
    fn a_hole_is_told_and_not_filled_in() {
        let s = Settings::of(&Analyse::default());
        let mut energy = Energy::default();
        energy.take(&feed(0., 1000, true, 10.), &s);
        energy.take(&feed(3., 1000, false, 10.), &s);
        assert!((energy.missed - 2.001).abs() < 1e-6 && energy.counted < 2., "{energy:?}");
        assert!(energy.taken < 1150. * 2.05);
        let mut panels = std::collections::BTreeMap::new();
        energy.panels(&s, &mut |id, panel| {
            panels.insert(id.to_owned(), panel);
        });
        let Panel::Values(v) = &panels["energy_total"] else { panic!() };
        assert_eq!((v.values.len(), v.values[3].level, v.actions.len()), (4, Level::Warning, 1));
    }

    #[test]
    fn a_long_count_keeps_a_bounded_history() {
        let mut energy = Energy::default();
        for n in 0..1_000_000 {
            energy.add(n as f64 * 0.1, 100.);
        }
        assert!(energy.history.len() <= KEPT && energy.history.len() > KEPT / 3);
        assert!(energy.history.windows(2).all(|w| w[0][0] < w[1][0] && w[0][1] <= w[1][1]));
        assert_eq!(clock(3725.), "1:02:05");
    }
}
