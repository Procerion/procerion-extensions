//! Power system analysis for the scope of Procerion Logic Studio (`plc_runtime_client::analysis`):
//! the fundamental of up to three voltages and currents as phasors, their symmetrical
//! components and unbalance, power and impedance over time, energy, and the harmonics.
//!
//! The channels are either the sampled waves, or RMS values and angles a measuring module has
//! worked out itself (the setting «Channels hold»), since most analog inputs are too slow to
//! sample 50 Hz.
pub mod fit;
mod energy;
mod over_time;

use fit::{complete, to_centre, wrapped, C};
use plc_runtime_client::analysis::{
    Analyse, Analysis, Axis, Bars, Choice, Description, Field, Input, Layout, Level, Line, Lines, Panel, PanelInfo, Phasors,
    Report, Row, Scale, Series, Setting, Table, ValueCard, Values, Vector, View, MAX_POINTS,
};
use procerion_i18n::{format, tr};
use std::collections::BTreeMap;

pub const CATALOG: &str = include_str!("translations.tsv");

/// The highest harmonic, as in EN 50160.
const HARMONICS: usize = 25;
/// At most this many periods of the waves in a panel.
const WAVE_PERIODS: f64 = 5.;
/// EN 50160: the unbalance a supply keeps under for 95 % of a week, in %.
const UNBALANCE_LIMIT: f64 = 2.;
/// EN 50160: the voltage's total harmonic distortion, in %.
const THD_LIMIT: f64 = 8.;
/// Studio's channel colours for the phases, and for the positive, negative and zero sequence.
const PHASE_COLORS: [u32; 3] = [0, 1, 2];
const SEQUENCE_COLORS: [u32; 3] = [3, 4, 5];
/// The unit vectors a phase lies from the first in a positive sequence.
const APART: [f64; 3] = [0., -120., 120.];

#[derive(Default)]
pub struct Power {
    energy: energy::Energy,
}

/// EN 50160's limit for a voltage harmonic in % of the fundamental.
fn en50160(order: usize) -> f64 {
    match order {
        2 | 17 => 2.,
        3 | 7 => 5.,
        4 => 1.,
        5 => 6.,
        9 | 19 | 23 | 25 => 1.5,
        11 => 3.5,
        13 => 3.,
        15 | 21 => 0.5,
        n if n % 2 == 0 && (6..=24).contains(&n) => 0.5,
        _ => f64::NAN,
    }
}

/// One wave: its fundamental and harmonics as RMS phasors, order 1 first.
#[derive(Clone, Debug, Default)]
struct Wave {
    orders: Vec<C>,
}

impl Wave {
    /// `f` of three waves, order by order.
    fn each(waves: &[Option<Wave>; 3], f: fn([Option<C>; 3]) -> [Option<C>; 3]) -> [Option<Wave>; 3] {
        let count = waves.iter().flatten().map(|w| w.orders.len()).max().unwrap_or(0);
        let orders: Vec<[Option<C>; 3]> = (0..count).map(|n| f([0, 1, 2].map(|p| waves[p].as_ref()?.orders.get(n).copied()))).collect();
        [0, 1, 2].map(|p| Some(Wave { orders: orders.iter().map(|o| o[p]).collect::<Option<Vec<C>>>().filter(|o| !o.is_empty())? }))
    }
    fn first(&self) -> C {
        self.orders.first().copied().unwrap_or_default()
    }
    /// RMS of the fundamental and the harmonics.
    fn rms(&self) -> f64 {
        self.orders.iter().map(|c| c.size() * c.size()).sum::<f64>().sqrt()
    }
    /// The harmonics' RMS in % of the fundamental; unknown without harmonics or a fundamental.
    fn thd(&self) -> f64 {
        if self.orders.len() < 2 || self.first().size() <= 0. {
            return f64::NAN;
        }
        self.orders[1..].iter().map(|c| c.size() * c.size()).sum::<f64>().sqrt() / self.first().size() * 100.
    }
    fn turn(&mut self, degrees: f64) {
        for (n, c) in self.orders.iter_mut().enumerate() {
            *c = c.turned(degrees * (n + 1) as f64);
        }
    }
}

/// What the samples gave.
#[derive(Clone, Debug, Default)]
struct Measured {
    /// To neutral, or between phases.
    u: [Option<Wave>; 3],
    /// Those the currents belong to: to neutral, or to the centre of the phases.
    own: [Option<Wave>; 3],
    i: [Option<Wave>; 3],
    frequency: f64,
    /// The angles between the voltages are measured, not assumed.
    angles: bool,
    /// The current angles are known.
    current_angles: bool,
    waves: BTreeMap<&'static str, Lines>,
    notes: Vec<String>,
}

/// The settings a request has.
struct Settings {
    names: [&'static str; 3],
    /// No neutral: the voltages are those between the phases, 1-2, 2-3 and 3-1.
    lines: bool,
    rms_channels: bool,
    peak: bool,
    by_current: bool,
    reversed: bool,
    nominal: f64,
    periods: f64,
    /// The periods of a point over time.
    window: f64,
    towards_source: bool,
    between: bool,
    zones: bool,
    reach: (f64, f64),
    resistance: f64,
    line_angle: f64,
}

impl Settings {
    fn of(request: &Analyse) -> Self {
        let is = |id: &str, value: &str| request.settings.get(id).is_some_and(|v| v == value);
        let number = |id: &str, standard: f64| {
            request.settings.get(id).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite() && *v > 0.).unwrap_or(standard)
        };
        Self {
            names: if is("names", "abc") { ["A", "B", "C"] } else { ["L1", "L2", "L3"] },
            lines: is("network", "lines"),
            rms_channels: is("channels", "rms"),
            peak: is("values", "peak"),
            by_current: is("reference", "current"),
            reversed: is("rotation", "acb"),
            nominal: number("nominal", 230.),
            periods: number("periods", 10.).clamp(2., 200.),
            window: number("window", 1.).clamp(1., 50.),
            towards_source: is("direction", "source"),
            between: is("loops", "between"),
            zones: is("zones", "show"),
            reach: (number("reach1", 8.), number("reach2", 14.)),
            resistance: number("resistance", 8.),
            line_angle: number("line_angle", 70.).clamp(10., 90.),
        }
    }
    /// What voltage `p` is called.
    fn voltage(&self, p: usize) -> String {
        if self.lines {
            format!("{}-{}", self.names[p], self.names[(p + 1) % 3])
        } else {
            self.names[p].into()
        }
    }
    /// RMS or peak, as chosen.
    fn shown(&self, rms: f64) -> f64 {
        if self.peak {
            rms * std::f64::consts::SQRT_2
        } else {
            rms
        }
    }
}

const U: [&str; 3] = ["u1", "u2", "u3"];
const I: [&str; 3] = ["i1", "i2", "i3"];

fn text(value: f64, digits: usize) -> String {
    if value.is_finite() {
        let text = format!("{value:.digits$}");
        // No «-0.00».
        if text.trim_start_matches(['-', '0', '.']).is_empty() {
            text.trim_start_matches('-').into()
        } else {
            text
        }
    } else {
        "–".into()
    }
}

fn with_unit(value: f64, digits: usize, unit: &str) -> String {
    if value.is_finite() {
        format!("{} {unit}", text(value, digits))
    } else {
        "–".into()
    }
}

/// The waves in the samples around cursor A, or the newest.
fn sampled(request: &Analyse, settings: &Settings) -> Result<Measured, String> {
    let times = &request.times_s;
    let mut notes = Vec::new();
    // A channel with hardly any values would leave no sample where all have one.
    let known = |id: &str| {
        request.inputs.get(id).map(|s| s.values.as_slice()).filter(|v| {
            v.len() == times.len() && v.iter().filter(|x| x.is_finite()).count() * 2 > v.len()
        })
    };
    let u1 = known("u1").ok_or_else(|| tr("Voltage 1 has no samples yet: press Record, or open a recording.").to_owned())?;
    let guess = fit::frequency(times, u1)
        .ok_or_else(|| tr("Voltage 1 has no clear period: at least two whole periods must be in view.").to_owned())?;
    let (first, last) = (times[0], times[times.len() - 1]);
    let dt = (last - first) / (times.len() - 1) as f64;
    let per_period = 1. / (guess * dt);
    if per_period < 4. {
        return Err(format(
            "Too few samples: {} per period of {} Hz. At least 4 are needed; record after a faster task.",
            &[&text(per_period, 1), &text(guess, 1)],
        ));
    }
    // The window: whole periods around the cursor, inside what there is.
    let span = (settings.periods / guess).min(last - first);
    let end = request.at_s.map_or(last, |t| t + span / 2.).clamp(first + span, last);
    let start = end - span;
    let from = times.partition_point(|t| *t < start - dt * 0.5);
    let to = times.partition_point(|t| *t <= end + dt * 0.5);
    let window = &times[from..to];
    let zero = (start + end) / 2.;
    let f = fit::refined(window, &u1[from..to], guess, fit::orders(window.len() / 2, per_period, 5));
    let present: Vec<(&str, &[f64])> = U.iter().chain(&I).filter_map(|id| Some((*id, &known(id)?[from..to]))).collect();
    let orders = fit::orders(window.len(), per_period, HARMONICS);
    let columns: Vec<&[f64]> = present.iter().map(|(_, v)| *v).collect();
    let fitted = fit::fit(window, zero, &columns, f, orders)
        .ok_or_else(|| tr("The samples in view cannot be told apart from noise: show more periods.").to_owned())?;
    if orders < HARMONICS {
        notes.push(format(
            "{} samples per period: harmonics are seen up to order {}.",
            &[&text(per_period, 1), &orders.to_string()],
        ));
    }
    let wave = |id: &str| {
        let at = present.iter().position(|(p, _)| *p == id)?;
        Some(Wave { orders: fitted[at].iter().map(|c| c.scaled(std::f64::consts::FRAC_1_SQRT_2)).collect() })
    };
    // The waves themselves, a few periods around the same moment.
    let middle = request.at_s.unwrap_or(last);
    let part = (WAVE_PERIODS / f).min(last - first);
    let stop = (middle + part / 2.).clamp(first + part, last);
    let (a, b) = (times.partition_point(|t| *t < stop - part - dt * 0.5), times.partition_point(|t| *t <= stop + dt * 0.5));
    let b = b.min(a + MAX_POINTS);
    let lines = |ids: [&str; 3], quantity: &str, unit: &str| Lines {
        x_name: String::new(),
        y_name: format!("{quantity} [{unit}]"),
        time: true,
        lines: (0..3)
            .filter_map(|p| {
                Some(Line {
                    name: if quantity == "U" { format!("U {}", settings.voltage(p)) } else { format!("{quantity} {}", settings.names[p]) },
                    color: PHASE_COLORS[p],
                    x: times[a..b].to_vec(),
                    y: known(ids[p])?[a..b].to_vec(),
                    ..Default::default()
                })
            })
            .collect(),
        ..Default::default()
    };
    // Both together, the currents dashed after an axis of their own.
    let mut both = lines(U, "U", "V");
    let currents = lines(I, "I", "A");
    if !currents.lines.is_empty() {
        both.right = Some(Axis { name: currents.y_name.clone(), ..Default::default() });
        both.lines.extend(currents.lines.iter().map(|l| Line { right: true, dashed: true, ..l.clone() }));
    }
    let (u, i) = (U.map(wave), I.map(wave));
    let (u, own, i) = if settings.lines { (Wave::each(&u, complete), Wave::each(&u, to_centre), Wave::each(&i, complete)) } else { (u.clone(), u, i) };
    // Read as voltages to neutral, those between phases give a power that is wrong but plausible.
    let ends = ["12", "23", "31", "ab", "bc", "ca", "l1l2", "l2l3", "l3l1"];
    let between = |name: &str| {
        let plain: String = name.rsplit('.').next().unwrap_or(name).chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
        ends.iter().any(|e| plain.ends_with(&format!("u{e}")) || (e.len() == 4 && plain.ends_with(e)))
    };
    if !settings.lines && request.inputs.get("u1").is_some_and(|c| between(&c.name)) {
        notes.push(tr("The voltages look like those between phases, by their names: choose «Without neutral» under Network.").into());
    }
    Ok(Measured {
        u,
        own,
        i,
        frequency: f,
        angles: true,
        current_angles: true,
        waves: [("waves_u", lines(U, "U", "V")), ("waves_i", currents), ("waves", both)].into(),
        notes,
    })
}

/// RMS values and angles at cursor A, or the newest: angles of the voltages after voltage 1,
/// and how far each current lags its own voltage.
fn from_module(request: &Analyse, settings: &Settings) -> Result<Measured, String> {
    let row = request.at_s.map_or(request.times_s.len(), |t| request.times_s.partition_point(|x| *x <= t)).saturating_sub(1);
    let value = |id: &str| request.inputs.get(id)?.values.get(row).copied().filter(|v| v.is_finite());
    if value("u1").is_none() {
        return Err(tr("Voltage 1 has no samples yet: press Record, or open a recording.").into());
    }
    let sign = if settings.reversed { -1. } else { 1. };
    let measured = [Some(0.), value("au2"), value("au3")];
    let angles = (0..3).all(|p| measured[p].is_some() || value(U[p]).is_none());
    let angle = |p: usize| measured[p].unwrap_or(sign * APART[p]);
    let single = |c: C| Wave { orders: vec![c] };
    let mut u = [0, 1, 2].map(|p| Some(C::polar(value(U[p])?, angle(p))));
    let own = if settings.lines { to_centre(u) } else { u };
    let lag = [value("ai1"), value("ai2"), value("ai3")];
    let current_angles = (0..3).all(|p| lag[p].is_some() || value(I[p]).is_none());
    let mut notes = Vec::new();
    if !angles {
        notes.push(tr("The angles between the voltages are assumed to be 120°: the sequence components need them measured.").to_owned());
    }
    if !current_angles {
        notes.push(tr("Currents without an angle are drawn along their voltage.").to_owned());
    }
    // A phase to the centre lies 30 degrees behind the voltage to the next phase.
    let base = |p: usize| own[p].map_or(angle(p) - if settings.lines { sign * 30. } else { 0. }, C::degrees);
    let mut i = [0, 1, 2].map(|p| Some(C::polar(value(I[p])?, base(p) - lag[p].unwrap_or(0.))));
    if settings.lines {
        u = complete(u);
        if current_angles {
            i = complete(i);
        }
    }
    Ok(Measured {
        u: u.map(|c| c.map(single)),
        own: own.map(|c| c.map(single)),
        i: i.map(|c| c.map(single)),
        frequency: value("f").unwrap_or(f64::NAN),
        angles,
        current_angles,
        waves: BTreeMap::new(),
        notes,
    })
}

/// Zero, positive and negative sequence of three phasors.
fn sequences(v: [C; 3], reversed: bool) -> [C; 3] {
    let s = if reversed { -120. } else { 120. };
    let sum = |b: f64, c: f64| v[0].plus(v[1].turned(b)).plus(v[2].turned(c)).scaled(1. / 3.);
    [sum(0., 0.), sum(s, -s), sum(-s, s)]
}

fn all(waves: &[Option<Wave>; 3]) -> Option<[C; 3]> {
    Some([waves[0].as_ref()?.first(), waves[1].as_ref()?.first(), waves[2].as_ref()?.first()])
}

fn vector(name: String, value: C, scale: u32, color: u32) -> Vector {
    Vector { name, size: value.size(), angle_deg: wrapped(value.degrees()), scale, color, dashed: scale == 1 }
}

fn panels(m: &Measured, s: &Settings) -> BTreeMap<String, Panel> {
    let mut panels = BTreeMap::new();
    let mut add = |id: &str, panel: Panel| {
        panels.insert(id.to_owned(), panel);
    };
    let angle = |c: C| with_unit(wrapped(c.degrees()), 2, "°").replace(" °", "°");
    let largest = m.u.iter().flatten().map(|w| w.first().size()).fold(0., f64::max);
    let volts = Scale { name: "U".into(), unit: "V".into(), full: s.shown(if largest > 1.2 * s.nominal { 0. } else { 1.2 * s.nominal }) };
    let amperes = Scale { name: "I".into(), unit: "A".into(), full: 0. };
    let shown = |c: C| c.scaled(s.shown(1.));

    // The phases.
    let mut vectors = Vec::new();
    for p in 0..3 {
        for (n, waves) in [&m.u, &m.i].into_iter().enumerate() {
            if let Some(w) = &waves[p] {
                let name = if n == 0 { format!("U {}", s.voltage(p)) } else { format!("I {}", s.names[p]) };
                vectors.push(vector(name, shown(w.first()), n as u32, PHASE_COLORS[p]));
            }
        }
    }
    add("phasors", Panel::Phasors(Phasors { scales: vec![volts, amperes.clone()], vectors, legend: true }));
    // Without neutral a voltage and a current do not belong to the same phase: a row each.
    let parts: Vec<(usize, bool, bool)> = if s.lines {
        (0..3).map(|p| (p, true, false)).chain((0..3).map(|p| (p, false, true))).collect()
    } else {
        (0..3).map(|p| (p, true, true)).collect()
    };
    let rows = parts
        .into_iter()
        .filter(|(p, u, i)| (*u && m.u[*p].is_some()) || (*i && m.i[*p].is_some()))
        .map(|(p, with_u, with_i)| {
            let first = |w: &Option<Wave>, with: bool| w.as_ref().filter(|_| with).map(Wave::first);
            let (u, i) = (first(&m.u[p], with_u), first(&m.i[p], with_i));
            let factor = match (first(&m.own[p], true), i) {
                (Some(u), Some(i)) if m.current_angles && i.size() > 0. => (u.degrees() - i.degrees()).to_radians().cos(),
                _ => f64::NAN,
            };
            let size = |c: Option<C>, digits, unit| c.map_or("–".into(), |c| with_unit(shown(c).size(), digits, unit));
            let at = |c: Option<C>| c.map_or("–".into(), angle);
            Row { color: Some(PHASE_COLORS[p]), cells: vec![if with_i { s.names[p].into() } else { s.voltage(p) }, size(u, 2, "V"), at(u), size(i, 3, "A"), at(i), text(factor, 3)] }
        })
        .collect();
    let columns = |first: &str, last: Option<&str>| {
        let mut names = vec![first.to_owned(), tr("Voltage").into(), tr("Angle").into(), tr("Current").into(), tr("Angle").into()];
        names.extend(last.map(str::to_owned));
        names
    };
    add("phases", Panel::Table(Table { columns: columns(tr("Phase"), Some("cos φ")), rows }));

    // The symmetrical components.
    let u = all(&m.u).filter(|_| m.angles).map(|v| sequences(v, s.reversed));
    let i = all(&m.i).filter(|_| m.angles && m.current_angles).map(|v| sequences(v, s.reversed));
    let order = [(1, "positive"), (2, "negative"), (0, "zero")];
    let missing = || Panel::Text { text: tr("The sequence components need all three voltages with their angles.").into() };
    for (n, (k, id)) in order.into_iter().enumerate() {
        add(
            id,
            match u {
                None => missing(),
                Some(_) if s.lines && k == 0 => Panel::Text { text: tr("Without neutral the voltages between the phases always add up to 0: the zero sequence cannot be seen in them.").into() },
                Some(u) => {
                    let mut vectors = vec![vector(format!("U{k}"), shown(u[k]), 0, SEQUENCE_COLORS[n])];
                    vectors.extend(i.map(|i| vector(format!("I{k}"), shown(i[k]), 1, SEQUENCE_COLORS[n])));
                    let volts = Scale { name: "U".into(), unit: "V".into(), full: 0. };
                    Panel::Phasors(Phasors { scales: vec![volts, amperes.clone()], vectors, legend: true })
                }
            },
        );
    }
    add(
        "sequences",
        match u {
            None => missing(),
            Some(u) => Panel::Table(Table {
                columns: columns(tr("Sequence"), None),
                rows: order
                    .into_iter()
                    .enumerate()
                    .map(|(n, (k, _))| {
                        let name = [tr("Positive (1)"), tr("Negative (2)"), tr("Zero (0)")][n];
                        let (size, at) = i.map_or(("–".into(), "–".into()), |i| (with_unit(shown(i[k]).size(), 3, "A"), angle(i[k])));
                        let (volts, turn) = if s.lines && k == 0 { ("–".into(), "–".into()) } else { (with_unit(shown(u[k]).size(), 2, "V"), angle(u[k])) };
                        Row { color: Some(SEQUENCE_COLORS[n]), cells: vec![name.into(), volts, turn, size, at] }
                    })
                    .collect(),
            }),
        },
    );
    let share = |v: Option<[C; 3]>, k: usize| v.filter(|v| v[1].size() > 0.).map_or(f64::NAN, |v| v[k].size() / v[1].size() * 100.);
    let (negative, zero) = (share(u, 2), if s.lines { f64::NAN } else { share(u, 0) });
    let mut cards = vec![
        ValueCard {
            name: tr("Voltage unbalance U2/U1").into(),
            text: with_unit(negative, 2, "%"),
            level: if negative.is_nan() { Level::Normal } else if negative > UNBALANCE_LIMIT { Level::Warning } else { Level::Good },
            hint: tr("EN 50160: at most 2 % for 95 % of a week, as means of ten minutes. This is the moment in view.").into(),
        },
        ValueCard { name: tr("Zero sequence U0/U1").into(), text: with_unit(zero, 2, "%"), ..Default::default() },
        ValueCard { name: tr("Current unbalance I2/I1").into(), text: with_unit(share(i, 2), 2, "%"), ..Default::default() },
        ValueCard { name: tr("Frequency").into(), text: with_unit(m.frequency, 3, "Hz"), ..Default::default() },
    ];
    // Turning the other way, a sound network is all negative sequence.
    if negative > 100. {
        cards.insert(0, ValueCard {
            name: tr("Phase order").into(),
            text: tr("Reversed").into(),
            level: Level::Warning,
            hint: tr("The negative sequence is larger than the positive: two phases are swapped, or the rotation setting is the other way.").into(),
        });
    }
    add("unbalance", Panel::Values(Values { values: cards, ..Default::default() }));

    // Power and distortion per phase.
    let present: Vec<usize> = (0..3).filter(|p| m.u[*p].is_some() || m.i[*p].is_some()).collect();
    let mut columns = vec![tr("Quantity").to_owned()];
    columns.extend(present.iter().map(|p| s.names[*p].to_owned()));
    columns.push("Σ".into());
    let mut rows = Vec::new();
    type Sum<'a> = Option<&'a dyn Fn(&[f64]) -> f64>;
    let mut line = |name: String, digits: usize, of: &dyn Fn(usize) -> f64, sum: Sum| {
        let values: Vec<f64> = present.iter().map(|p| of(*p)).collect();
        let mut cells = vec![name];
        cells.extend(values.iter().map(|v| text(*v, digits)));
        cells.push(sum.map_or(String::new(), |sum| text(sum(&values), digits)));
        rows.push(Row { color: None, cells });
    };
    let rms = |w: &Option<Wave>| w.as_ref().map_or(f64::NAN, Wave::rms);
    let thd = |w: &Option<Wave>| w.as_ref().map_or(f64::NAN, Wave::thd);
    // Active and reactive power over every order, in W and var.
    let power = |p: usize| match (&m.own[p], &m.i[p]) {
        (Some(u), Some(i)) if m.current_angles => u.orders.iter().zip(&i.orders).fold(C::default(), |sum, (u, i)| {
            sum.plus(C::polar(u.size() * i.size(), u.degrees() - i.degrees()))
        }),
        _ => C { re: f64::NAN, im: f64::NAN },
    };
    let apparent = |p: usize| rms(&m.own[p]) * rms(&m.i[p]);
    let total = |values: &[f64]| values.iter().sum::<f64>();
    // The columns are the phases: these rows go 1-2, 2-3, 3-1.
    let between = if s.lines { " 1-2 2-3 3-1" } else { "" };
    line(format!("U RMS{between} [V]"), 2, &|p| rms(&m.u[p]), None);
    line("I RMS [A]".into(), 3, &|p| rms(&m.i[p]), None);
    line(format!("THD U{between} [%]"), 2, &|p| thd(&m.u[p]), None);
    line("THD I [%]".into(), 2, &|p| thd(&m.i[p]), None);
    line("P [W]".into(), 1, &|p| power(p).re, Some(&total));
    line("Q [var]".into(), 1, &|p| power(p).im, Some(&total));
    line("S [VA]".into(), 1, &apparent, Some(&total));
    let all_factor = |_: &[f64]| present.iter().map(|p| power(*p).re).sum::<f64>() / present.iter().map(|p| apparent(*p)).sum::<f64>();
    line(tr("Power factor").into(), 3, &|p| power(p).re / apparent(p), Some(&all_factor));
    add("quality", Panel::Table(Table { columns, rows }));
    let worst = m.u.iter().map(thd).filter(|v| v.is_finite()).fold(f64::NAN, f64::max);
    add(
        "distortion",
        Panel::Values(Values {
            values: vec![ValueCard {
                name: tr("Highest THD U").into(),
                text: with_unit(worst, 2, "%"),
                level: if worst.is_nan() { Level::Normal } else if worst > THD_LIMIT { Level::Warning } else { Level::Good },
                hint: tr("EN 50160: at most 8 %, as means of ten minutes. This is the moment in view.").into(),
            }],
            ..Default::default()
        }),
    );

    // The harmonics in % of the fundamental, from the second on.
    for (id, waves, quantity, limited) in [("harmonics_u", &m.u, "U", true), ("harmonics_i", &m.i, "I", false)] {
        let count = waves.iter().flatten().map(|w| w.orders.len()).max().unwrap_or(0);
        add(
            id,
            if count < 2 {
                Panel::Text { text: tr("Harmonics need the sampled waves, with more samples per period.").into() }
            } else {
                Panel::Bars(Bars {
                    unit: "%".into(),
                    categories: (2..=count).map(|n| n.to_string()).collect(),
                    series: (0..3)
                        .filter_map(|p| {
                            let w = waves[p].as_ref()?;
                            let first = w.first().size();
                            let values = w.orders[1..].iter().map(|c| if first > 0. { c.size() / first * 100. } else { f64::NAN }).collect();
                            Some(Series { name: if limited { format!("U {}", s.voltage(p)) } else { format!("{quantity} {}", s.names[p]) }, color: PHASE_COLORS[p], values })
                        })
                        .collect(),
                    limits: if limited { (2..=count).map(en50160).collect() } else { Vec::new() },
                })
            },
        );
    }
    for id in ["waves_u", "waves_i", "waves"] {
        add(
            id,
            match m.waves.get(id) {
                Some(lines) if !lines.lines.is_empty() => Panel::Lines(lines.clone()),
                _ => Panel::Text { text: tr("No sampled waves.").into() },
            },
        );
    }
    panels
}

fn choice(value: &str, name: &str) -> Choice {
    Choice { value: value.into(), name: name.into() }
}

fn setting(id: &str, name: &str, hint: &str, choices: Vec<Choice>) -> Setting {
    Setting { id: id.into(), name: name.into(), hint: hint.into(), standard: choices[0].value.clone(), choices, range: None }
}

fn number(id: &str, name: &str, hint: &str, standard: f64, range: (f64, f64)) -> Setting {
    Setting { id: id.into(), name: name.into(), hint: hint.into(), standard: standard.to_string(), choices: Vec::new(), range: Some(range) }
}

impl Analysis for Power {
    fn describe(&mut self, language: &str) -> Description {
        procerion_i18n::set_code(language);
        let mut inputs = Vec::new();
        let phase = |ids: [&str; 3], name: &str, hint: &str, letters: [&str; 2]| -> Vec<Input> {
            (0..3)
                .map(|p| {
                    let letter = ["a", "b", "c"][p];
                    let usual = letters.iter().flat_map(|l| {
                        [format!("{l}l{}", p + 1), format!("{l}{}", p + 1), format!("{l}l{}n", p + 1), format!("{l}{letter}")]
                    });
                    // Between phases: «u12», «ul1l2», «uab».
                    let next = (p + 1) % 3;
                    let lines = letters.iter().filter(|l| "uv".contains(**l)).flat_map(|l| {
                        [format!("{l}{}{}", p + 1, next + 1), format!("{l}l{}l{}", p + 1, next + 1), format!("{l}{letter}{}", ["a", "b", "c"][next])]
                    });
                    let usual = usual.chain(lines);
                    Input {
                        id: ids[p].into(),
                        name: format(name, &[&(p + 1).to_string()]),
                        hint: hint.into(),
                        required: ids[p] == "u1",
                        usual_names: usual.collect(),
                    }
                })
                .collect()
        };
        inputs.extend(phase(U, "Voltage {}", tr("In volts, phase to neutral. In a network without neutral: between phases 1-2, 2-3 and 3-1; two of them are enough."), ["u", "v"]));
        inputs.extend(phase(I, "Current {}", tr("In amperes, positive towards the load. In a network without neutral two of the three are enough."), ["i", "a"]));
        // «a1» is more often an analog input than a current.
        for input in &mut inputs[3..] {
            input.usual_names.retain(|n| n.starts_with('i'));
        }
        let angles = [
            ("au2", "Angle of voltage 2", tr("Degrees after voltage 1, about -120. Only for channels that hold RMS values.")),
            ("au3", "Angle of voltage 3", tr("Degrees after voltage 1, about 120. Only for channels that hold RMS values.")),
            ("ai1", "Phase angle 1", tr("How far the current lags its phase voltage, in degrees (without neutral: the voltage to the centre of the phases). Only for channels that hold RMS values.")),
            ("ai2", "Phase angle 2", tr("How far the current lags its phase voltage, in degrees (without neutral: the voltage to the centre of the phases). Only for channels that hold RMS values.")),
            ("ai3", "Phase angle 3", tr("How far the current lags its phase voltage, in degrees (without neutral: the voltage to the centre of the phases). Only for channels that hold RMS values.")),
            ("f", "Frequency", tr("In Hz. Only for channels that hold RMS values; otherwise it is found in voltage 1.")),
        ];
        inputs.extend(angles.map(|(id, name, hint)| {
            let usual = match id {
                "au2" => vec!["phiu2", "angleu2"],
                "au3" => vec!["phiu3", "angleu3"],
                "ai1" => vec!["phi1", "phil1"],
                "ai2" => vec!["phi2", "phil2"],
                "ai3" => vec!["phi3", "phil3"],
                _ => vec!["frequency", "freq"],
            };
            Input { id: id.into(), name: tr(name).into(), hint: hint.into(), required: false, usual_names: usual.into_iter().map(str::to_owned).collect() }
        }));
        let panel = |id: &str, name: &str| PanelInfo { id: id.into(), name: name.into() };
        let one = |id: &str| Layout::tabs([id]);
        Description {
            // Nothing of a newer format is used, so Studio 0.999.359 and 0.999.360 take it too.
            format: 2,
            field: Some(Field { id: "power-systems".into(), name: tr("Power systems").into() }),
            max_samples: 20_000,
            fresh: true,
            inputs,
            settings: [vec![
                setting("channels", tr("Channels hold"), tr("Sampled waves, or RMS values and angles from a measuring module."), vec![choice("samples", tr("The waves")), choice("rms", tr("RMS values and angles"))]),
                setting("network", tr("Network"), tr("With neutral (TN, 230/400 V) the voltages are phase to neutral. Without (IT and TT, 230 V) they are between the phases, and power is worked out from them and the currents."), vec![choice("neutral", tr("With neutral")), choice("lines", tr("Without neutral"))]),
                setting("values", tr("Show"), "", vec![choice("rms", "RMS"), choice("peak", tr("Peak"))]),
                setting("reference", tr("Angle 0°"), tr("What the other angles are measured from."), vec![choice("voltage", tr("Voltage 1")), choice("current", tr("Current 1"))]),
                setting("rotation", tr("Rotation"), tr("The order the phases pass their peak in."), vec![choice("abc", "1-2-3"), choice("acb", "1-3-2")]),
                setting("names", tr("Phase names"), "", vec![choice("l", "L1 L2 L3"), choice("abc", "A B C")]),
                number("nominal", tr("Nominal voltage [V]"), tr("Phase to neutral, or between phases without neutral. The outer ring is 1.2 times this."), 230., (1., 1_000_000.)),
                number("periods", tr("Periods"), tr("How many periods the values are worked out over, around cursor A or the newest."), 10., (2., 200.)),
            ], over_time::settings()].concat(),
            panels: vec![
                panel("phasors", tr("Phasor diagram")),
                panel("positive", tr("Positive sequence (1)")),
                panel("negative", tr("Negative sequence (2)")),
                panel("zero", tr("Zero sequence (0)")),
                panel("phases", tr("Phase quantities (fundamental)")),
                panel("sequences", tr("Sequence components")),
                panel("unbalance", tr("Unbalance and frequency")),
                panel("quality", tr("Power and distortion")),
                panel("distortion", tr("Highest distortion")),
                panel("harmonics_u", tr("Voltage harmonics")),
                panel("harmonics_i", tr("Current harmonics")),
                panel("waves_u", tr("Voltage waves")),
                panel("waves_i", tr("Current waves")),
                panel("waves", tr("Voltage and current waves")),
                panel("power_trend", tr("Power over time (P, Q, S)")),
                panel("triangle", tr("Power triangle")),
                panel("voltage_trend", tr("Voltage and cos φ over time")),
                panel("power_phases", tr("Power per phase (fundamental)")),
                panel("energy", tr("Energy over time")),
                panel("energy_total", tr("Energy")),
                panel("impedance_plane", tr("Impedance plane (R/X)")),
                panel("impedance", tr("Impedance (fundamental)")),
                panel("z_size", tr("Impedance over time")),
                panel("z_angle", tr("Impedance angle over time")),
            ],
            views: vec![
                View {
                    id: "phasors".into(),
                    name: tr("Phasors").into(),
                    icon: "phasors".into(),
                    hint: tr("Voltages and currents as vectors, with sequence components and unbalance").into(),
                    seconds: Some(0.2),
                    layout: Layout::stacked(
                        0.7,
                        Layout::beside(
                            0.36,
                            one("phasors"),
                            Layout::stacked(
                                0.52,
                                Layout::beside(0.334, one("positive"), Layout::beside(0.5, one("negative"), one("zero"))),
                                Layout::stacked(0.62, Layout::beside(0.52, one("phases"), one("sequences")), one("unbalance")),
                            ),
                        ),
                        Layout::tabs(["waves_u", "waves_i", "scope.time"]),
                    ),
                },
                View {
                    id: "quality".into(),
                    name: tr("Power quality").into(),
                    icon: "bars".into(),
                    hint: tr("Harmonics with the limits of EN 50160, distortion and power per phase").into(),
                    seconds: Some(0.2),
                    layout: Layout::beside(
                        0.7,
                        Layout::stacked(0.5, Layout::tabs(["waves_u", "waves_i", "scope.time"]), Layout::tabs(["harmonics_u", "harmonics_i"])),
                        Layout::stacked(0.6, one("quality"), Layout::tabs(["unbalance", "distortion"])),
                    ),
                },
                View {
                    id: "power".into(),
                    name: tr("Power and energy").into(),
                    icon: "energy".into(),
                    hint: tr("Active and reactive power over time, the power triangle, and energy in and out").into(),
                    seconds: Some(5.),
                    layout: Layout::stacked(
                        0.68,
                        Layout::stacked(
                            0.5,
                            Layout::beside(0.6, one("power_trend"), one("triangle")),
                            Layout::beside(0.6, one("voltage_trend"), one("power_phases")),
                        ),
                        Layout::beside(0.75, one("energy"), one("energy_total")),
                    ),
                },
                View {
                    id: "impedance".into(),
                    name: tr("Impedance").into(),
                    icon: "plane".into(),
                    hint: tr("The impedance seen from the measurement, in the R/X plane with reference zones").into(),
                    seconds: Some(0.5),
                    layout: Layout::stacked(
                        0.7,
                        Layout::beside(0.52, one("impedance_plane"), Layout::stacked(0.28, one("impedance"), Layout::stacked(0.5, one("z_size"), one("z_angle")))),
                        Layout::tabs(["waves", "waves_u", "waves_i", "scope.time"]),
                    ),
                },
            ],
        }
    }

    fn analyse(&mut self, request: &Analyse) -> Result<Report, String> {
        procerion_i18n::set_code(&request.language);
        let settings = Settings::of(request);
        if let Some(fresh) = &request.fresh {
            self.energy.take(fresh, &settings);
        }
        if request.action.as_deref() == Some(energy::RESET) {
            self.energy.reset();
        }
        let mut counted = BTreeMap::new();
        self.energy.panels(&settings, &mut |id, panel| {
            counted.insert(id.to_owned(), panel);
        });
        // Currents counted the other way, from here on.
        let mut turned = None;
        if settings.towards_source {
            let mut copy = Analyse { fresh: None, ..request.clone() };
            for p in 0..3 {
                let (id, turn): (&str, fn(&mut f64)) = if settings.rms_channels { (["ai1", "ai2", "ai3"][p], |v| *v += 180.) } else { (I[p], |v| *v = -*v) };
                copy.inputs.get_mut(id).into_iter().flat_map(|s| &mut s.values).for_each(turn);
            }
            turned = Some(copy);
        }
        let request = turned.as_ref().unwrap_or(request);
        let found = if settings.rms_channels { from_module(request, &settings) } else { sampled(request, &settings) };
        let mut measured = match found {
            Ok(measured) => measured,
            // What has been counted stays, also when the samples in view give nothing.
            Err(why) if !self.energy.is_empty() => return Ok(Report { message: why, panels: counted, ..Default::default() }),
            Err(why) => return Err(why),
        };
        let trend = if settings.rms_channels { over_time::from_module(request, &settings) } else { over_time::sampled(request, &settings, measured.frequency) };
        if let Some(trend) = trend {
            let mut add = |id: &str, panel: Panel| {
                counted.insert(id.to_owned(), panel);
            };
            over_time::power_panels(&trend, &settings, &mut add);
            over_time::impedance_panels(&trend, &settings, &mut add);
        }
        // Every angle from the chosen reference.
        let reference = if settings.by_current { measured.i[0].as_ref() } else { measured.u[0].as_ref() };
        match reference.map(Wave::first).filter(|c| c.size() > 0.) {
            Some(c) => {
                let turn = -c.degrees();
                measured.u.iter_mut().chain(&mut measured.own).chain(&mut measured.i).flatten().for_each(|w| w.turn(turn));
            }
            None => measured.notes.push(tr("The reference for the angles is 0 or has no channel.").into()),
        }
        let mut panels = panels(&measured, &settings);
        panels.append(&mut counted);
        Ok(Report { message: measured.notes.join(" "), panels, ..Default::default() })
    }
}

#[cfg(test)]
mod tests;
