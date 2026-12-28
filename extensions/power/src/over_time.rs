//! The fundamental along the samples in view, one point per window of a few periods: power,
//! voltage and impedance over time, and the impedance plane with its reference zones.
use crate::fit::{self, complete, to_centre, C};
use crate::{choice, number, setting, text, with_unit, Settings, I, PHASE_COLORS, U};
use plc_runtime_client::analysis::{Analyse, Area, Samples, Axis, Line, Lines, Mark, Panel, Path, Plane, Row, Setting, Table};
use procerion_i18n::tr;
use std::collections::BTreeMap;

/// At most this many points in a curve.
const POINTS: usize = 300;
/// A current under this share of the largest in view gives no impedance.
const LEAST_CURRENT: f64 = 0.01;
/// The slope of a zone's lower edge under the R axis, and of its left edge past the X axis.
const DIRECTIONAL: (f64, f64) = (15., 30.);
/// An impedance beyond this many times the outer zone does not widen the plane.
const BEYOND: f64 = 3.;

/// The fundamentals around one time, as RMS phasors.
#[derive(Clone, Copy, Debug)]
pub struct Moment {
    pub t: f64,
    /// The voltages as measured, to neutral or between phases.
    pub u: [Option<C>; 3],
    /// The voltages the currents belong to: to neutral, or to the centre of the phases.
    pub own: [Option<C>; 3],
    pub i: [Option<C>; 3],
    /// Without neutral the power of a part of the phases means nothing.
    all: bool,
}

impl Moment {
    fn of(t: f64, u: [Option<C>; 3], i: [Option<C>; 3], s: &Settings) -> Self {
        if s.lines {
            Self { t, u: complete(u), own: to_centre(u), i: complete(i), all: true }
        } else {
            Self { t, u, own: u, i, all: false }
        }
    }
    /// Active and reactive power of a phase, in W and var.
    pub fn power(&self, p: usize) -> Option<C> {
        let (u, i) = (self.own[p]?, self.i[p]?);
        Some(u.times(C { im: -i.im, ..i }))
    }
    /// The sum over the phases that have both.
    pub fn total(&self) -> Option<C> {
        if self.all && (0..3).any(|p| self.power(p).is_none()) {
            return None;
        }
        (0..3).filter_map(|p| self.power(p)).reduce(C::plus)
    }
    /// The voltage and current of a loop: a phase, or between it and the next.
    fn loop_of(&self, p: usize, between: bool) -> Option<(C, C)> {
        let q = (p + 1) % 3;
        let across = |v: &[Option<C>; 3]| if between { Some(v[p]?.plus(v[q]?.scaled(-1.))) } else { v[p] };
        Some((across(&self.own)?, across(&self.i)?))
    }
}

/// The curves' points in time order, and the moment looked at.
#[derive(Clone, Debug)]
pub struct Trend {
    pub points: Vec<Moment>,
    pub now: Moment,
}

/// From the sampled waves of `frequency`.
pub fn sampled(request: &Analyse, settings: &Settings, frequency: f64) -> Option<Trend> {
    let times = &request.times_s;
    let (first, last) = (*times.first()?, *times.last()?);
    let dt = (last - first) / (times.len() - 1).max(1) as f64;
    let window = (settings.window / frequency).min(last - first);
    let channels: Vec<(bool, usize, &[f64])> = [(true, U), (false, I)]
        .into_iter()
        .flat_map(|(voltage, ids)| (0..3).filter_map(move |p| Some((voltage, p, request.inputs.get(ids[p])?.values.as_slice()))))
        .filter(|(_, _, v)| v.len() == times.len() && v.iter().any(|x| x.is_finite()))
        .collect();
    let at = |t: f64| -> Option<Moment> {
        let from = times.partition_point(|x| *x < t - window / 2. - dt * 0.25);
        let to = times.partition_point(|x| *x < t + window / 2. - dt * 0.25).max(from);
        let columns: Vec<&[f64]> = channels.iter().map(|(_, _, v)| &v[from..to]).collect();
        let orders = fit::orders(to - from, 1. / (frequency * dt), 5);
        let fitted = fit::fit(&times[from..to], t, &columns, frequency, orders)?;
        let (mut u, mut i) = ([None; 3], [None; 3]);
        for ((voltage, p, _), orders) in channels.iter().zip(fitted) {
            let value = orders.first()?.scaled(std::f64::consts::FRAC_1_SQRT_2);
            *(if *voltage { &mut u[*p] } else { &mut i[*p] }) = Some(value);
        }
        Some(Moment::of(t, u, i, settings))
    };
    let (start, end) = (first + window / 2., last - window / 2.);
    let count = (((end - start) / dt).round() as usize + 1).min(POINTS);
    let points = (0..count).filter_map(|n| at(start + (end - start) * n as f64 / (count - 1).max(1) as f64)).collect();
    Some(Trend { points, now: at(request.at_s.unwrap_or(last).clamp(start, end.max(start)))? })
}

/// One row of RMS values and angles of a measuring module. A current without its angle is left
/// out: it gives neither power nor impedance.
pub fn module_moment(inputs: &BTreeMap<String, Samples>, row: usize, t: f64, s: &Settings) -> Moment {
    let value = |id: &str| inputs.get(id)?.values.get(row).copied().filter(|v| v.is_finite());
    let sign = if s.reversed { -1. } else { 1. };
    let u = [0, 1, 2].map(|p| {
        let measured = if p == 0 { None } else { value(["", "au2", "au3"][p]) };
        Some(C::polar(value(U[p])?, measured.unwrap_or(sign * crate::APART[p])))
    });
    let own = if s.lines { to_centre(u) } else { u };
    let i = [0, 1, 2].map(|p| Some(C::polar(value(I[p])?, own[p]?.degrees() - value(["ai1", "ai2", "ai3"][p])?)));
    Moment::of(t, u, i, s)
}

/// From RMS values and angles of a measuring module, a point per sample.
pub fn from_module(request: &Analyse, settings: &Settings) -> Option<Trend> {
    let at = |row: usize| module_moment(&request.inputs, row, request.times_s[row], settings);
    let rows = request.times_s.len();
    let step = rows.div_ceil(POINTS).max(1);
    let now = request.at_s.map_or(rows, |t| request.times_s.partition_point(|x| *x <= t).max(1)).checked_sub(1)?;
    Some(Trend { points: (0..rows).step_by(step).map(at).collect(), now: at(now) })
}

/// A part of a phasor, power or impedance.
type Part = fn(C) -> f64;

/// What to divide by and the prefix, for values up to `largest`.
pub fn prefix(largest: f64) -> (f64, &'static str) {
    match largest {
        v if v >= 1e6 => (1e6, "M"),
        v if v >= 1e3 => (1e3, "k"),
        _ => (1., ""),
    }
}

fn curve(name: impl Into<String>, color: u32, trend: &Trend, value: String, of: impl Fn(&Moment) -> f64) -> Line {
    Line { name: name.into(), color, value, x: trend.points.iter().map(|m| m.t).collect(), y: trend.points.iter().map(of).collect(), ..Default::default() }
}

fn cos_phi(s: Option<C>) -> f64 {
    s.filter(|s| s.size() > 0.).map_or(f64::NAN, |s| s.re / s.size())
}

/// The panels of power: over time, as a triangle and per phase.
pub fn power_panels(trend: &Trend, s: &Settings, add: &mut impl FnMut(&str, Panel)) {
    let now = &trend.now;
    let Some(total) = now.total() else {
        for id in ["power_trend", "triangle", "power_phases"] {
            let text = if s.lines {
                tr("Without neutral, power needs at least two voltages between phases and two currents, with their angles.")
            } else {
                tr("Power needs the voltage and the current of a phase, with the angle between them.")
            };
            add(id, Panel::Text { text: text.into() });
        }
        return voltage_panel(trend, s, add);
    };
    let largest = trend.points.iter().chain([now]).filter_map(Moment::total).map(C::size).fold(0., f64::max);
    let (by, k) = prefix(largest);
    let parts: [(&str, u32, &str, Part); 3] = [("S", 2, "VA", C::size), ("P", 0, "W", |s| s.re), ("Q", 1, "var", |s| s.im)];
    let shown = |of: fn(C) -> f64, unit: &str| with_unit(of(total) / by, 2, &format!("{k}{unit}"));
    add(
        "power_trend",
        Panel::Lines(Lines {
            y_name: format!("{k}W/{k}var"),
            time: true,
            from_zero: true,
            lines: parts
                .iter()
                .map(|(name, color, unit, of)| curve(*name, *color, trend, shown(*of, unit), |m| m.total().map_or(f64::NAN, |s| of(s) / by)))
                .collect(),
            ..Default::default()
        }),
    );
    let (p, q) = (total.re / by, total.im / by);
    let side = |name: &str, color, unit, of, x: [f64; 2], y: [f64; 2]| Path {
        name: name.into(),
        color,
        label: format!("{name} = {}", shown(of, unit)),
        arrow: true,
        x: x.into(),
        y: y.into(),
        ..Default::default()
    };
    let phi = total.im.atan2(total.re);
    let arc: Vec<f64> = (0..=24).map(|n| phi * f64::from(n) / 24.).collect();
    let radius = total.size() / by * 0.22;
    add(
        "triangle",
        Panel::Plane(Plane {
            bare: true,
            paths: vec![
                side("P", 0, "W", |s| s.re, [0., p], [0., 0.]),
                side("Q", 1, "var", |s| s.im, [p, p], [0., q]),
                side("S", 2, "VA", C::size, [0., p], [0., q]),
                Path { name: "φ".into(), color: 3, x: arc.iter().map(|a| radius * a.cos()).collect(), y: arc.iter().map(|a| radius * a.sin()).collect(), ..Default::default() },
            ],
            marks: vec![Mark { text: format!("φ = {}°", text(phi.to_degrees(), 1)), color: 3, bare: true, x: radius * (phi / 2.).cos(), y: radius * (phi / 2.).sin(), ..Default::default() }],
            ..Default::default()
        }),
    );
    let mut rows: Vec<Row> = (0..3)
        .filter(|p| now.own[*p].is_some() || now.i[*p].is_some())
        .map(|p| {
            let size = |c: Option<C>, digits| text(c.map_or(f64::NAN, C::size), digits);
            let power = now.power(p);
            let part = |of: fn(C) -> f64| text(power.map_or(f64::NAN, |s| of(s) / by), 2);
            let cells = vec![s.names[p].into(), size(now.own[p], 1), size(now.i[p], 2), part(|s| s.re), part(|s| s.im), part(C::size), text(cos_phi(power), 3)];
            Row { color: Some(PHASE_COLORS[p]), cells }
        })
        .collect();
    rows.push(Row { color: None, cells: vec!["Σ".into(), String::new(), String::new(), text(p, 2), text(q, 2), text(total.size() / by, 2), text(cos_phi(Some(total)), 3)] });
    let columns = vec![tr("Phase").into(), if s.lines { tr("U to centre [V]").into() } else { "U [V]".into() }, "I [A]".into(), format!("P [{k}W]"), format!("Q [{k}var]"), format!("S [{k}VA]"), "cos φ".into()];
    add("power_phases", Panel::Table(Table { columns, rows }));
    voltage_panel(trend, s, add);
}

fn voltage_panel(trend: &Trend, s: &Settings, add: &mut impl FnMut(&str, Panel)) {
    let size = |m: &Moment, p: usize| m.u[p].map_or(f64::NAN, C::size);
    let mut lines: Vec<Line> = (0..3)
        .filter(|p| trend.now.u[*p].is_some())
        .map(|p| curve(format!("U {}", s.voltage(p)), PHASE_COLORS[p], trend, with_unit(size(&trend.now, p), 1, "V"), |m| size(m, p)))
        .collect();
    let mut right = None;
    if trend.now.total().is_some() {
        lines.push(Line { right: true, dashed: true, ..curve("cos φ", 3, trend, text(cos_phi(trend.now.total()), 3), |m| cos_phi(m.total())) });
        right = Some(Axis { name: "cos φ".into(), least: 0.05, ..Default::default() });
    }
    add("voltage_trend", Panel::Lines(Lines { y_name: "U [V]".into(), time: true, least: s.nominal * 0.02, right, lines, ..Default::default() }));
}

/// A reference zone, as a quadrilateral characteristic: its corners as (R, X).
fn zone(reach: f64, s: &Settings) -> Vec<(f64, f64)> {
    let slope = s.line_angle.to_radians().tan();
    let (down, left) = (DIRECTIONAL.0.to_radians().tan(), DIRECTIONAL.1.to_radians().tan());
    let top = reach * s.line_angle.to_radians().sin();
    let corner = s.resistance / (1. + down / slope);
    vec![(0., 0.), (corner, -corner * down), (s.resistance + top / slope, top), (-top * left, top)]
}

fn inside(corners: &[(f64, f64)], z: C) -> bool {
    let mut within = false;
    for (n, a) in corners.iter().enumerate() {
        let b = corners[(n + 1) % corners.len()];
        if (a.1 > z.im) != (b.1 > z.im) && z.re < (b.0 - a.0) * (z.im - a.1) / (b.1 - a.1) + a.0 {
            within = !within;
        }
    }
    within
}

/// The panels of impedance: the plane, the table and the curves over time.
pub fn impedance_panels(trend: &Trend, s: &Settings, add: &mut impl FnMut(&str, Panel)) {
    let loops: Vec<usize> = (0..3).filter(|p| trend.now.loop_of(*p, s.between).is_some()).collect();
    let current = |m: &Moment, p: usize| m.loop_of(p, s.between).map_or(0., |(_, i)| i.size());
    let largest = trend.points.iter().chain([&trend.now]).flat_map(|m| loops.iter().map(|p| current(m, *p))).fold(0., f64::max);
    if loops.is_empty() || largest <= 0. {
        for id in ["impedance_plane", "impedance", "z_size", "z_angle"] {
            add(id, Panel::Text { text: tr("Impedance needs a voltage and a current that is not 0, with the angle between them.").into() });
        }
        return;
    }
    let z = |m: &Moment, p: usize| m.loop_of(p, s.between).filter(|(_, i)| i.size() >= largest * LEAST_CURRENT).and_then(|(u, i)| u.over(i));
    let name = |p: usize| if s.between { format!("Z {}-{}", s.names[p], s.names[(p + 1) % 3]) } else { format!("Z {}", s.names[p]) };
    let zones: Vec<(String, Vec<(f64, f64)>)> = if s.zones {
        [s.reach.0, s.reach.1].into_iter().enumerate().map(|(n, reach)| (procerion_i18n::format("Zone {}", &[&(n + 1).to_string()]), zone(reach, s))).collect()
    } else {
        Vec::new()
    };

    // The plane: each loop's path through the view, where it starts and where it is now.
    let mut paths = Vec::new();
    let mut marks = Vec::new();
    for p in &loops {
        let known: Vec<(f64, C)> = trend.points.iter().filter_map(|m| Some((m.t, z(m, *p)?))).collect();
        if let (Some((_, start)), true) = (known.first(), marks.is_empty()) {
            marks.push(Mark { text: tr("Start").into(), color: PHASE_COLORS[*p], x: start.re, y: start.im, ..Default::default() });
        }
        paths.push(Path {
            name: name(*p),
            color: PHASE_COLORS[*p],
            arrow: true,
            x: known.iter().map(|k| k.1.re).collect(),
            y: known.iter().map(|k| k.1.im).collect(),
            times_s: known.iter().map(|k| k.0).collect(),
            ..Default::default()
        });
    }
    for (n, p) in loops.iter().enumerate() {
        if let Some(now) = z(&trend.now, *p) {
            let sign = if now.im < 0. { '-' } else { '+' };
            let told = format!("{} = {} {sign} j{} Ω\n|Z| = {} Ω   ∠ {}°", name(*p), text(now.re, 2), text(now.im.abs(), 2), text(now.size(), 2), text(now.degrees(), 1));
            marks.push(Mark { text: if n == 0 { told } else { String::new() }, color: PHASE_COLORS[*p], ring: true, x: now.re, y: now.im, ..Default::default() });
        }
    }
    // A load far outside the zones would make them a dot.
    let limit = if s.zones { s.reach.0.max(s.reach.1).max(s.resistance) * BEYOND } else { f64::INFINITY };
    let far = |x: f64, y: f64| x.hypot(y) > limit;
    let range = paths.iter().any(|p| p.x.iter().zip(&p.y).any(|(x, y)| far(*x, *y))).then(|| {
        let near = paths.iter().flat_map(|p| p.x.iter().copied().zip(p.y.iter().copied())).filter(|(x, y)| !far(*x, *y));
        zones.iter().flat_map(|z| z.1.iter().copied()).chain(near).fold([0_f64; 4], |r, (x, y)| [r[0].min(x), r[1].max(x), r[2].min(y), r[3].max(y)])
    });
    let areas = zones
        .iter()
        .enumerate()
        .map(|(n, (name, corners))| Area { name: name.clone(), color: 3, dashed: n > 0, x: corners.iter().map(|c| c.0).collect(), y: corners.iter().map(|c| c.1).collect() })
        .collect();
    add("impedance_plane", Panel::Plane(Plane { x_name: "R [Ω]".into(), y_name: "X [Ω]".into(), areas, paths, marks, range, ..Default::default() }));

    let mut columns: Vec<String> = vec![tr("Loop").into(), "R [Ω]".into(), "X [Ω]".into(), "|Z| [Ω]".into(), "∠Z [°]".into(), "I [A]".into()];
    if s.zones {
        columns.push(tr("Zone").into());
    }
    let rows = loops
        .iter()
        .map(|p| {
            let now = z(&trend.now, *p);
            let part = |of: fn(C) -> f64, digits| text(now.map_or(f64::NAN, of), digits);
            let mut cells = vec![name(*p), part(|z| z.re, 2), part(|z| z.im, 2), part(C::size, 2), part(C::degrees, 1), text(current(&trend.now, *p), 2)];
            if s.zones {
                cells.push(zones.iter().position(|zone| now.is_some_and(|z| inside(&zone.1, z))).map_or("–".into(), |n| (n + 1).to_string()));
            }
            Row { color: Some(PHASE_COLORS[*p]), cells }
        })
        .collect();
    add("impedance", Panel::Table(Table { columns, rows }));
    for (id, y_name, from_zero, least, unit, of) in [("z_size", "|Z| [Ω]", true, 0., " Ω", C::size as fn(C) -> f64), ("z_angle", "∠Z [°]", false, 10., "°", C::degrees)] {
        let lines = loops
            .iter()
            .map(|p| {
                let at = |m: &Moment| z(m, *p).map_or(f64::NAN, of);
                let digits = if from_zero { 2 } else { 1 };
                curve(name(*p), PHASE_COLORS[*p], trend, format!("{}{unit}", text(at(&trend.now), digits)), at)
            })
            .collect();
        add(id, Panel::Lines(Lines { y_name: y_name.into(), time: true, from_zero, least, lines, ..Default::default() }));
    }
}

pub fn settings() -> Vec<Setting> {
    vec![
        number("window", tr("Periods per point"), tr("How many periods each point of power and impedance over time is worked out over. Around a sudden change a point mixes before and after."), 1., (1., 50.)),
        setting("direction", tr("Positive current"), tr("Which way the current transformers count. Turning it swaps energy in and out, and turns the impedance half a turn."), vec![choice("load", tr("Towards the load")), choice("source", tr("Towards the source"))]),
        setting("loops", tr("Impedance of"), tr("A phase to neutral, without compensation for the earth return, or between two phases."), vec![choice("phase", tr("Each phase")), choice("between", tr("Between phases"))]),
        setting("zones", tr("Reference zones"), tr("Two areas to compare with. They are not the settings of a relay."), vec![choice("hide", tr("Hide")), choice("show", tr("Show"))]),
        number("reach1", tr("Zone 1, reach [Ω]"), tr("Along the line's angle."), 8., (0.001, 100_000.)),
        number("reach2", tr("Zone 2, reach [Ω]"), tr("Along the line's angle."), 14., (0.001, 100_000.)),
        number("resistance", tr("Resistive reach [Ω]"), tr("How far to the right of the line the zones go."), 8., (0.001, 100_000.)),
        number("line_angle", tr("Line angle [°]"), "", 70., (10., 90.)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zone_holds_its_line_and_not_what_lies_behind() {
        let s = Settings::of(&Analyse::default());
        let corners = zone(8., &s);
        assert!(inside(&corners, C::polar(7.9, 70.)));
        assert!(!inside(&corners, C::polar(8.1, 70.)));
        assert!(inside(&corners, C { re: 7., im: 0. }));
        assert!(!inside(&corners, C { re: 9., im: 0. }));
        assert!(!inside(&corners, C::polar(3., 180. + 70.)));
        // A line straight up.
        assert!(zone(8., &Settings { line_angle: 90., ..s }).iter().all(|c| c.0.is_finite() && c.1.is_finite()));
    }

    #[test]
    fn prefixes_follow_the_size() {
        assert_eq!(prefix(950.), (1., ""));
        assert_eq!(prefix(6870.), (1e3, "k"));
        assert_eq!(prefix(2.5e6), (1e6, "M"));
    }
}
