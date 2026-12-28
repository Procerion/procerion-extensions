//! Control loop analysis for the scope of Procerion Logic Studio (`plc_runtime_client::analysis`):
//! how a measurement answered each step of its setpoint (dead time, rise, overshoot, settling),
//! one tuning beside another, and how well the loop keeps its setpoint from day to day.
//!
//! It only looks: nothing is written to the PLC, and no parameters are proposed.
pub mod step;

use plc_runtime_client::analysis::{
    Action, Analyse, Analysis, Band, Chart, ChartAxis, Choice, Curve, Description, Field, Flag, Input, Layout, Level, Line, Lines, Mark, Panel, PanelInfo, Report, Row, Setting, Table, ValueCard, Values, View,
    FORMAT,
};
use procerion_i18n::{format, tr};
use std::collections::BTreeMap;
use step::{absolute_error, answer, oscillation, steps, thinned, Answer, Oscillation, Step};

pub const CATALOG: &str = include_str!("translations.tsv");

/// Points in a line of a panel.
const POINTS: usize = 3000;
/// The newest steps in the table.
const LISTED: usize = 12;
/// The buttons under the key figures.
const KEEP: &str = "keep";
const FORGET: &str = "forget";
/// Studio's channel colours.
const MEASURED: u32 = 0;
const SETPOINT: u32 = 1;
const GOOD: u32 = 2;
const PARTS: [u32; 3] = [1, 2, 3];
const BEFORE: u32 = 5;
const TUNING: [&str; 3] = ["kp", "ti", "td"];

/// A step with its answer, detached from the recording so it can be kept.
#[derive(Clone, Debug)]
struct Result {
    step: Step,
    answer: Answer,
    /// Seconds after the step, the way made in %, and the error in shares of the step.
    t: Vec<f64>,
    way: Vec<f64>,
    error: Vec<f64>,
    /// Gain, integral and derivative time; in seconds where `timed`, which a TIME is.
    tuning: [f64; 3],
    timed: [bool; 3],
}

impl Result {
    fn tuned(&self, n: usize) -> String {
        if self.timed[n] {
            seconds(Some(self.tuning[n]))
        } else {
            number(self.tuning[n])
        }
    }
    fn seconds(&self) -> f64 {
        self.t.last().copied().unwrap_or(0.)
    }
    /// The error per unit of the step added up over `seconds`: the same for a large and a small
    /// step of the same loop.
    fn spent(&self, seconds: f64) -> f64 {
        absolute_error(&self.t, &self.error, 0., seconds)
    }
}

#[derive(Default)]
pub struct Loop {
    /// The step «Keep as before» was pressed for.
    kept: Option<Result>,
}

struct Settings {
    tolerance: f64,
    least: f64,
    low: f64,
    high: f64,
    unit: String,
}

impl Settings {
    fn of(request: &Analyse) -> Self {
        let number = |id: &str, or: f64| request.settings.get(id).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(or);
        let unit = request.settings.get("unit").filter(|u| *u != "none").cloned().unwrap_or_default();
        Self { tolerance: number("tolerance", 0.), least: number("least", 0.), low: number("low", 0.), high: number("high", 100.), unit }
    }
    fn value(&self, v: f64) -> String {
        with_unit(v, &self.unit)
    }
    fn axis(&self, name: &str) -> String {
        if self.unit.is_empty() {
            name.into()
        } else {
            format!("{name} [{}]", self.unit).trim_start().into()
        }
    }
}

fn number(v: f64) -> String {
    match v.abs() {
        _ if !v.is_finite() => "–".into(),
        a if a >= 1000. => format!("{v:.0}"),
        a if a >= 100. => format!("{v:.1}"),
        a if a >= 1. || a < 5e-7 => format!("{v:.2}"),
        a if a >= 0.01 => format!("{v:.3}"),
        _ => format!("{v:.2e}"),
    }
}

fn with_unit(v: f64, unit: &str) -> String {
    if unit.is_empty() || !v.is_finite() {
        number(v)
    } else {
        format!("{} {unit}", number(v))
    }
}

fn seconds(v: Option<f64>) -> String {
    match v.filter(|v| v.is_finite()) {
        None => "–".into(),
        Some(v) if v < 1. => format!("{:.0} ms", v * 1000.),
        Some(v) if v < 100. => format!("{v:.1} s"),
        Some(v) if v < 600. => format!("{v:.0} s"),
        Some(v) if v < 36_000. => format!("{:.1} min", v / 60.),
        Some(v) => format!("{:.1} h", v / 3600.),
    }
}

fn percent(v: f64) -> String {
    with_unit(v, "%")
}

fn line(name: &str, color: u32, dashed: bool, x: &[f64], y: &[f64]) -> Line {
    let (x, y) = thinned(x, y, POINTS);
    Line { name: name.into(), color, dashed, x, y, ..Default::default() }
}

fn text(text: &str) -> Panel {
    Panel::Text { text: text.into() }
}

fn table(columns: &[&str], rows: Vec<(String, Vec<String>)>) -> Panel {
    let rows = rows.into_iter().map(|(name, cells)| Row { color: None, cells: std::iter::once(name).chain(cells).collect() }).collect();
    Panel::Table(Table { columns: columns.iter().map(|c| (*c).to_owned()).collect(), rows })
}

fn swings(found: Option<Oscillation>, s: &Settings) -> (String, Level) {
    match found {
        None => (tr("Not seen").into(), Level::Good),
        Some(o) if o.decays => (format("Dies out, period {}", &[&seconds(Some(o.period_s))]), Level::Normal),
        Some(o) => (format("Goes on: ±{} every {}", &[&s.value(o.amplitude), &seconds(Some(o.period_s))]), Level::Error),
    }
}

/// Changes smaller than this mean nothing.
fn change(before: Option<f64>, now: Option<f64>) -> String {
    match before.zip(now) {
        Some((b, n)) if b > 1e-9 && n.is_finite() => format!("{:+.0} %", 100. * (n - b) / b),
        _ => "–".into(),
    }
}

impl Analysis for Loop {
    fn describe(&mut self, language: &str) -> Description {
        procerion_i18n::set_code(language);
        let input = |id: &str, name: &str, hint: &str, required: bool, usual: &[&str]| Input {
            id: id.into(),
            name: name.into(),
            hint: hint.into(),
            required,
            usual_names: usual.iter().map(|n| (*n).to_owned()).collect(),
        };
        let choice = |value: &str| Choice { value: value.into(), name: if value == "none" { tr("None").into() } else { value.into() } };
        let setting = |id: &str, name: &str, hint: &str, standard: &str, range: (f64, f64)| Setting {
            id: id.into(),
            name: name.into(),
            hint: hint.into(),
            standard: standard.into(),
            choices: Vec::new(),
            range: Some(range),
        };
        let panel = |id: &str, name: &str| PanelInfo { id: id.into(), name: name.into() };
        let one = |id: &str| Layout::tabs([id]);
        Description {
            format: FORMAT,
            max_samples: 0,
            fresh: false,
            field: Some(Field { id: "process-control".into(), name: tr("Process control").into() }),
            inputs: vec![
                input("sp", tr("Setpoint"), tr("What the loop is to hold. A step in it is what the answer is measured from."), true, &["sp", "setpoint", "setpt", "settpunkt", "sollwert", "consigne", "wsp", "reference"]),
                input("pv", tr("Measurement"), tr("What the loop controls, such as a temperature, a pressure or a flow."), true, &["pv", "processvalue", "actual", "actualvalue", "measured", "measurement", "istwert", "erverdi", "mesure"]),
                input("out", tr("Output"), tr("What the controller sends to the valve, the drive or the heater."), false, &["out", "output", "cv", "mv", "signal", "power", "stellwert", "padrag", "sortie", "valve"]),
                input("p", tr("P part"), tr("The controller's own parts of the output, when it has them as variables."), false, &["p", "ppart", "pterm", "proportional"]),
                input("i", tr("I part"), tr("The controller's own parts of the output, when it has them as variables."), false, &["i", "ipart", "iterm", "integral"]),
                input("d", tr("D part"), tr("The controller's own parts of the output, when it has them as variables."), false, &["d", "dpart", "dterm", "derivative"]),
                input("kp", tr("Gain"), tr("Recorded with the loop, each step says which tuning it was made with."), false, &["kp", "gain", "kc", "forsterkning"]),
                input("ti", tr("Integral time"), tr("Recorded with the loop, each step says which tuning it was made with."), false, &["ti", "tn", "integraltime", "resettime"]),
                input("td", tr("Derivative time"), tr("Recorded with the loop, each step says which tuning it was made with."), false, &["td", "tv", "derivativetime", "ratetime"]),
            ],
            settings: vec![
                setting("tolerance", tr("Tolerance ±"), tr("Settled is when the measurement stays this close to the setpoint. 0: 5 % of the step, or 2 % of the setpoint when there is no step."), "0", (0., 1e9)),
                setting("least", tr("Least step"), tr("Smaller changes of the setpoint are not steps. 0: a fiftieth of what the loop moved over."), "0", (0., 1e9)),
                Setting {
                    id: "unit".into(),
                    name: tr("Unit").into(),
                    hint: tr("The unit of the setpoint and the measurement.").into(),
                    standard: "none".into(),
                    choices: ["none", "°C", "K", "%", "Pa", "kPa", "bar", "m³/h", "l/s", "m³/s", "m/s", "mm", "rpm", "kW", "g/kg", "ppm", "pH"].map(choice).into(),
                    range: None,
                },
                setting("low", tr("Output, lowest"), tr("Where the output is limited: time at a limit is time the loop cannot do more."), "0", (-1e9, 1e9)),
                setting("high", tr("Output, highest"), tr("Where the output is limited: time at a limit is time the loop cannot do more."), "100", (-1e9, 1e9)),
            ],
            panels: vec![
                panel("response", tr("Step response")),
                panel("output", tr("Output and its parts")),
                panel("error", tr("Control error")),
                panel("figures", tr("Key figures")),
                panel("results", tr("Step results")),
                panel("compare", tr("Before and now")),
                panel("overlay", tr("Answers on top of each other")),
                panel("steps", tr("Steps in view")),
                panel("kept", tr("How the loop keeps its setpoint")),
                panel("valve", tr("Measurement against output")),
            ],
            views: vec![
                View {
                    id: "pid".into(),
                    name: tr("PID analysis").into(),
                    icon: "step".into(),
                    hint: tr("How the loop answers a step of its setpoint: dead time, rise, overshoot and settling, with one tuning beside another").into(),
                    seconds: Some(300.),
                    layout: Layout::beside(
                        0.68,
                        Layout::stacked(0.46, one("response"), Layout::stacked(0.55, one("output"), Layout::tabs(["error", "scope.time"]))),
                        Layout::stacked(0.27, one("figures"), Layout::stacked(0.5, Layout::tabs(["results", "steps"]), Layout::tabs(["compare", "overlay"]))),
                    ),
                },
                View {
                    id: "quality".into(),
                    name: tr("Loop quality").into(),
                    icon: "gauge".into(),
                    hint: tr("How well the loop keeps its setpoint over time, whether it hunts, and how much it works the valve").into(),
                    seconds: Some(3600.),
                    layout: Layout::beside(
                        0.66,
                        Layout::stacked(0.4, one("scope.time"), Layout::stacked(0.5, one("error"), one("output"))),
                        Layout::stacked(0.45, one("kept"), one("valve")),
                    ),
                },
            ],
        }
    }

    fn analyse(&mut self, request: &Analyse) -> std::result::Result<Report, String> {
        procerion_i18n::set_code(&request.language);
        let s = Settings::of(request);
        let times = &request.times_s;
        let channel = |id: &str| request.inputs.get(id).map(|c| c.values.as_slice()).filter(|v| v.len() == times.len() && v.iter().any(|v| v.is_finite()));
        let sp = channel("sp").ok_or_else(|| tr("The setpoint has no samples yet: press Record, or open a recording."))?;
        let pv = channel("pv").ok_or_else(|| tr("The measurement has no samples yet: press Record, or open a recording."))?;
        if times.len() < 5 {
            return Err(tr("Too few samples in view.").into());
        }
        let least = if s.least > 0. { s.least } else { step::least_step(sp, pv) };
        // A TIME is recorded in nanoseconds.
        let timed = TUNING.map(|id| request.inputs.get(id).is_some_and(|c| c.kind == "TIME"));
        let results: Vec<Result> = steps(times, sp, pv, least)
            .into_iter()
            .map(|step| {
                let rows = step.first..step.end;
                let size = (step.to - step.from).abs();
                let mut tuning = TUNING.map(|id| channel(id).and_then(|v| v[rows.clone()].iter().copied().find(|v| v.is_finite())).unwrap_or(f64::NAN));
                for n in (0..3).filter(|n| timed[*n]) {
                    tuning[n] /= 1e9;
                }
                Result {
                    answer: answer(times, sp, pv, &step, self.tolerance(&s, Some(&step), sp)),
                    t: times[rows.clone()].iter().map(|t| t - step.t0).collect(),
                    way: pv[rows.clone()].iter().map(|v| 100. * (v - step.start) / (step.to - step.start)).collect(),
                    error: rows.map(|n| (sp[n] - pv[n]) / size).collect(),
                    tuning,
                    timed,
                    step,
                }
            })
            .collect();
        // Cursor A chooses the step it stands in; otherwise the newest.
        let chosen = request.at_s.and_then(|at| results.iter().rposition(|r| r.step.t0 <= at)).unwrap_or(if request.at_s.is_some() { 0 } else { results.len().saturating_sub(1) });
        let now = results.get(chosen);
        match request.action.as_deref() {
            Some(KEEP) => self.kept = now.cloned().or(self.kept.take()),
            Some(FORGET) => self.kept = None,
            _ => {}
        }
        // Compared with the step kept, or the one before the same way, or just the one before.
        let earlier = &results[..chosen.min(results.len())];
        let same_way = |r: &&Result| now.is_some_and(|n| (n.step.to > n.step.from) == (r.step.to > r.step.from));
        let before = self.kept.as_ref().or_else(|| earlier.iter().rev().find(same_way).or(earlier.last()));

        let tolerance = self.tolerance(&s, now.map(|r| &r.step), sp);
        let mut panels = BTreeMap::new();
        let mut add = |id: &str, panel: Panel| {
            panels.insert(id.to_owned(), panel);
        };
        // The step with a little before it, or everything.
        let rows = now.map_or(0..times.len(), |r| {
            let lead = times[r.step.first] - (times[r.step.end - 1] - times[r.step.first]) * 0.08;
            let earliest = if chosen > 0 { results[chosen - 1].step.first } else { 0 };
            times.partition_point(|t| *t < lead).max(earliest)..r.step.end
        });
        let part = |v: &[f64]| v[rows.clone()].to_vec();
        let x = part(times);

        let mut response = Lines {
            y_name: s.axis(""),
            time: true,
            lines: vec![line(tr("Setpoint"), SETPOINT, true, &x, &part(sp)), line(tr("Measurement"), MEASURED, false, &x, &part(pv))],
            ..Default::default()
        };
        if let Some(r) = now {
            let a = &r.answer;
            let t0 = r.step.t0;
            response.bands = vec![Band { name: format!("±{}", s.value(tolerance)), color: GOOD, x: Some([t0, x[x.len() - 1].max(t0)]), y: Some([r.step.to - tolerance, r.step.to + tolerance]) }];
            let flags = [
                (tr("Dead time"), a.dead_s, 3),
                (tr("90 %"), a.at_90_s, 4),
                (tr("Peak"), a.peak.map(|p| p.0), BEFORE),
                (tr("Settled"), a.settling_s, GOOD),
            ];
            response.flags = flags.into_iter().filter_map(|(name, at, color)| Some(Flag { text: format!("{name} {}", seconds(at)), color, x: t0 + at? })).collect();
        }
        add("response", Panel::Lines(response));

        let out = channel("out");
        let parts: Vec<Line> = [("p", tr("P part")), ("i", tr("I part")), ("d", tr("D part"))]
            .into_iter()
            .zip(PARTS)
            .filter_map(|((id, name), color)| Some(line(name, color, false, &x, &part(channel(id)?))))
            .collect();
        let mut lines: Vec<Line> = out.map(|v| line(tr("Output"), MEASURED, false, &x, &part(v))).into_iter().collect();
        lines.extend(parts);
        let none = tr("Choose the controller's output under «Channels and settings» to see it here.");
        add("output", if lines.is_empty() { text(none) } else { Panel::Lines(Lines { time: true, from_zero: true, lines, ..Default::default() }) });

        let error: Vec<f64> = rows.clone().map(|n| sp[n] - pv[n]).collect();
        let band = Band { name: String::new(), color: GOOD, x: None, y: Some([-tolerance, tolerance]) };
        add("error", Panel::Lines(Lines { y_name: s.axis(""), time: true, from_zero: true, lines: vec![line(tr("Setpoint − measurement"), MEASURED, false, &x, &error)], bands: vec![band], ..Default::default() }));

        let after = now.map(|r| r.step.first..r.step.end).unwrap_or(0..times.len());
        let error: Vec<f64> = after.clone().map(|n| sp[n] - pv[n]).collect();
        let noise = now.map_or(0., |r| r.step.noise);
        let swing = oscillation(&times[after.clone()], &error, (tolerance / 2.).max(3. * noise), now.is_some());
        self.answers(now, before, &results, chosen, tolerance, swing, &s, &mut add);

        // Everything in view, steps or not.
        let kept = step::kept(times, sp, pv, tolerance);
        let mut rows = Vec::new();
        if let Some(k) = &kept {
            let hours = k.seconds / 3600.;
            rows.extend([
                (tr("Time in view").to_owned(), vec![seconds(Some(k.seconds))]),
                (format("Within ±{}", &[&s.value(tolerance)]), vec![percent(k.inside)]),
                (tr("Mean error").into(), vec![s.value(k.mean_error)]),
                (tr("RMS error").into(), vec![s.value(k.rms_error)]),
                (tr("Largest error").into(), vec![s.value(k.largest_error)]),
                (tr("Oscillation").into(), vec![swings(swing, &s).0]),
            ]);
            if let Some(w) = out.and_then(|v| step::work(times, v, s.low, s.high)) {
                rows.extend([
                    (tr("Output, movement per hour").to_owned(), vec![number(w.travel / hours)]),
                    (tr("Output, turns per hour").into(), vec![number(w.turns as f64 / hours)]),
                    (tr("Output at a limit").into(), vec![percent(w.at_limit)]),
                ]);
            }
        }
        add("kept", table(&["", tr("In view")], rows));

        match out {
            Some(out) => {
                let known: Vec<usize> = (0..times.len()).filter(|n| out[*n].is_finite() && pv[*n].is_finite()).collect();
                let every = known.len().div_ceil(POINTS).max(1);
                let shown: Vec<usize> = known.iter().copied().step_by(every).collect();
                let of = |v: &[f64]| shown.iter().map(|n| v[*n]).collect::<Vec<f64>>();
                let at = request.at_s.map_or(known.last().copied(), |at| known.iter().copied().find(|n| times[*n] >= at));
                let marks = at.map(|n| Mark { text: format!("{} · {}", number(out[n]), s.value(pv[n])), color: SETPOINT, ring: true, x: out[n], y: pv[n], ..Default::default() }).into_iter().collect();
                let curve = Curve { name: tr("Measurement against output").into(), color: Some(MEASURED), x: of(out), y: of(pv), times_s: of(times), ..Default::default() };
                let axis = |name: String| ChartAxis { name, ..Default::default() };
                add("valve", Panel::Chart(Chart { x: axis(tr("Output").into()), y: axis(s.axis(tr("Measurement"))), curves: vec![curve], marks, ..Default::default() }));
            }
            None => add("valve", text(none)),
        }

        let message = match (now, results.len()) {
            (None, _) => tr("No step of the setpoint in view: the step panels wait for one, or show a longer time.").to_owned(),
            (Some(r), _) if r.step.ramp_s > 0. => format("The setpoint takes {} to get there, so the answer is to a ramp and not a clean step.", &[&seconds(Some(r.step.ramp_s))]),
            (_, 1) => String::new(),
            (_, n) => format("Step {} of {} in view. Cursor A chooses another.", &[&(chosen + 1).to_string(), &n.to_string()]),
        };
        Ok(Report { message, panels, ..Default::default() })
    }
}

impl Loop {
    fn tolerance(&self, s: &Settings, step: Option<&Step>, sp: &[f64]) -> f64 {
        if s.tolerance > 0. {
            return s.tolerance;
        }
        match step {
            Some(step) => (step.to - step.from).abs() * 0.05,
            None => {
                let known: Vec<f64> = sp.iter().copied().filter(|v| v.is_finite()).collect();
                (known.iter().sum::<f64>() / known.len().max(1) as f64).abs() * 0.02
            }
        }
    }

    /// The panels about the chosen step and the one it is compared with.
    #[allow(clippy::too_many_arguments)]
    fn answers(&self, now: Option<&Result>, before: Option<&Result>, all: &[Result], chosen: usize, tolerance: f64, swing: Option<Oscillation>, s: &Settings, add: &mut impl FnMut(&str, Panel)) {
        let Some(r) = now else {
            for id in ["figures", "results", "compare", "overlay", "steps"] {
                add(id, text(tr("Change the setpoint in one jump while the scope records, and wait until the loop is at rest again.")));
            }
            return;
        };
        let a = &r.answer;
        let size = (r.step.to - r.step.from).abs();
        let (swing_text, swing_level) = swings(swing, s);
        let card = |name: &str, text: String, level: Level, hint: &str| ValueCard { name: name.into(), text, level, hint: hint.into() };
        let over = if a.overshoot > 25. { Level::Warning } else { Level::Normal };
        let mut actions = vec![Action { id: KEEP.into(), name: tr("Keep as before").into(), hint: tr("Compares the steps to come with this one, also in the next recording: press it before changing the tuning").into() }];
        if let Some(kept) = &self.kept {
            let made = format("From {} to {}", &[&s.value(kept.step.from), &s.value(kept.step.to)]);
            actions.push(Action { id: FORGET.into(), name: tr("Forget the one kept").into(), hint: made });
        }
        let settling = if a.settling_s.is_some() { Level::Good } else { Level::Normal };
        add(
            "figures",
            Panel::Values(Values {
                values: vec![
                    card(tr("Rise, 10–90 %"), seconds(a.rise_s), Level::Normal, tr("How long the measurement took from 10 to 90 % of the way.")),
                    card(tr("Overshoot"), percent(a.overshoot), over, tr("How far past the setpoint it went, in per cent of the step.")),
                    card(tr("Settling"), seconds(a.settling_s), settling, tr("Until it stayed within the tolerance. A dash: it has not, or only just.")),
                    card(tr("Oscillation"), swing_text.clone(), swing_level, tr("Whether the error swings around the setpoint at a steady pace.")),
                ],
                actions,
            }),
        );
        let row = |name: &str, value: String| (name.to_owned(), vec![value]);
        let mut rows = vec![
            row(tr("Step"), format!("{} → {}", s.value(r.step.from), s.value(r.step.to))),
            row(tr("Dead time"), seconds(a.dead_s)),
            row(tr("Rise, 10–90 %"), seconds(a.rise_s)),
            row(tr("Peak"), a.peak.map_or("–".into(), |(t, v)| format!("{} · {}", s.value(v), seconds(Some(t))))),
            row(tr("Overshoot"), percent(a.overshoot)),
            (format("Settling, ±{}", &[&s.value(tolerance)]), vec![seconds(a.settling_s)]),
            row(tr("Error at the end"), s.value(if a.last_error.abs() < tolerance / 20. { 0. } else { a.last_error })),
            (format("IAE over {}", &[&seconds(Some(r.seconds()))]), vec![with_unit(r.spent(r.seconds()) * size, &if s.unit.is_empty() { "s".into() } else { format!("{}·s", s.unit) })]),
            row(tr("Oscillation"), swing_text),
        ];
        let tuning: Vec<usize> = (0..3).filter(|n| all.iter().chain(before).any(|r| r.tuning[*n].is_finite())).collect();
        let names = [tr("Gain"), tr("Integral time"), tr("Derivative time")];
        rows.extend(tuning.iter().map(|n| row(names[*n], r.tuned(*n))));
        add("results", table(&[tr("Figure"), tr("Value")], rows));

        let shared = before.map_or(0., |b| b.seconds().min(r.seconds()));
        match before {
            None => {
                for id in ["compare", "overlay"] {
                    add(id, text(tr("Two steps are needed: change the tuning and step again, or keep this one as before.")));
                }
            }
            Some(b) => {
                let mut rows: Vec<(String, Vec<String>)> = Vec::new();
                let mut row = |name: String, of: &dyn Fn(&Result) -> Option<f64>, show: &dyn Fn(Option<f64>) -> String| {
                    rows.push((name, vec![show(of(b)), show(of(r)), change(of(b), of(r))]));
                };
                row(tr("Dead time").into(), &|r| r.answer.dead_s, &seconds);
                row(tr("Rise, 10–90 %").into(), &|r| r.answer.rise_s, &seconds);
                row(tr("Overshoot").into(), &|r| Some(r.answer.overshoot), &|v| percent(v.unwrap_or(f64::NAN)));
                row(tr("Settling").into(), &|r| r.answer.settling_s, &seconds);
                // Over the same time, and per unit of the step, so unlike steps can be compared.
                row(format("IAE per unit over {}", &[&seconds(Some(shared))]), &|r| Some(r.spent(shared)), &|v| with_unit(v.unwrap_or(f64::NAN), "s"));
                for n in &tuning {
                    rows.push((names[*n].into(), vec![b.tuned(*n), r.tuned(*n), change(Some(b.tuning[*n]), Some(r.tuning[*n]))]));
                }
                add("compare", table(&[tr("Figure"), tr("Before"), tr("Now"), tr("Change")], rows));
                let goal = Line { name: tr("Setpoint").into(), color: SETPOINT, dashed: true, x: vec![0., b.seconds().max(r.seconds())], y: vec![100., 100.], ..Default::default() };
                add(
                    "overlay",
                    Panel::Lines(Lines {
                        x_name: tr("Seconds after the step").into(),
                        y_name: "%".into(),
                        from_zero: true,
                        lines: vec![goal, line(tr("Before"), BEFORE, false, &b.t, &b.way), line(tr("Now"), MEASURED, false, &r.t, &r.way)],
                        ..Default::default()
                    }),
                );
            }
        }

        let mut columns = vec![tr("At"), tr("From"), tr("To"), tr("Rise"), tr("Overshoot"), tr("Settling")];
        columns.extend(tuning.iter().map(|n| names[*n]));
        let first = all.len().saturating_sub(LISTED);
        let rows = all.iter().enumerate().skip(first).map(|(n, r)| {
            let a = &r.answer;
            let mut cells = vec![format!("{:.1} s", r.step.t0), s.value(r.step.from), s.value(r.step.to), seconds(a.rise_s), percent(a.overshoot), seconds(a.settling_s)];
            cells.extend(tuning.iter().map(|n| r.tuned(*n)));
            Row { color: (n == chosen).then_some(MEASURED), cells }
        });
        add("steps", Panel::Table(Table { columns: columns.iter().map(|c| (*c).to_owned()).collect(), rows: rows.collect() }));
    }
}

#[cfg(test)]
mod tests;
