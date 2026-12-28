//! Ventilation analysis for the scope of Procerion Logic Studio
//! (`plc_runtime_client::analysis`): moist air in a T-x or Mollier diagram, and an air handling
//! unit's heat recovery, coil, fans and filters.
//!
//! It only looks: nothing is written to the PLC.
pub mod air;
pub mod unit;

use plc_runtime_client::analysis::{
    Analyse, Analysis, Axis, Band, Chart, ChartAxis, Choice, Curve, Description, Field, Input, Layout, Level, Line, Lines, Mark, Panel, PanelInfo, Report, Row, Setting, Table, ValueCard, Values, View, FORMAT,
};
use procerion_i18n::{format, tr};
use std::collections::BTreeMap;
use unit::{Air, Measured, Unit, EXHAUST, EXTRACT, OUTDOOR, RECOVERED, SUPPLY};

pub const CATALOG: &str = include_str!("translations.tsv");

/// Points in the curves over time: each the mean of the samples it stands for.
const POINTS: usize = 600;
/// Studio's channel colours of the five points.
const COLORS: [u32; 5] = [0, 3, 1, 2, 5];
/// Of the supply and the extract side.
const SIDES: [u32; 2] = [1, 2];
const TEMPERATURES: [&str; 5] = ["t_out", "t_rec", "t_sup", "t_ext", "t_exh"];
const HUMIDITIES: [&str; 4] = ["rh_out", "rh_rec", "rh_sup", "rh_ext"];

struct Settings {
    /// kPa.
    pressure: f64,
    mean_s: f64,
    mollier: bool,
    standard: bool,
    /// To m³/s and kW.
    flow: f64,
    flow_unit: String,
    fan: f64,
    filter_limit: f64,
}

impl Settings {
    fn of(request: &Analyse) -> Self {
        let number = |id: &str, or: f64| request.settings.get(id).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(or);
        let is = |id: &str, value: &str| request.settings.get(id).is_some_and(|v| v == value);
        let flow_unit = request.settings.get("flow_unit").filter(|u| ["m³/h", "l/s", "m³/s"].contains(&u.as_str())).cloned().unwrap_or("m³/h".into());
        Self {
            pressure: number("pressure", 1013.25).clamp(500., 1100.) / 10.,
            mean_s: number("mean", 10.).clamp(0., 3600.),
            mollier: is("diagram", "mollier"),
            standard: is("flow_at", "standard"),
            flow: match flow_unit.as_str() {
                "l/s" => 1e-3,
                "m³/s" => 1.,
                _ => 1. / 3600.,
            },
            flow_unit,
            fan: if is("fan_unit", "W") { 1e-3 } else { 1. },
            filter_limit: number("filter_limit", 0.),
        }
    }
}

fn number(v: f64) -> String {
    match v.abs() {
        _ if !v.is_finite() => "–".into(),
        a if a >= 1000. => format!("{v:.0}"),
        a if a >= 100. => format!("{v:.1}"),
        _ => format!("{v:.2}"),
    }
}

/// With so many decimals, and no minus before a 0.
fn fixed(v: f64, decimals: usize) -> String {
    if !v.is_finite() {
        return "–".into();
    }
    let text = format!("{v:.decimals$}");
    if text.starts_with('-') && !text.bytes().any(|b| (b'1'..=b'9').contains(&b)) { text[1..].into() } else { text }
}

fn signed(v: f64, decimals: usize) -> String {
    let text = fixed(v, decimals);
    if v.is_finite() && !text.starts_with('-') && text.bytes().any(|b| (b'1'..=b'9').contains(&b)) { format!("+{text}") } else { text }
}

fn with_unit(text: String, unit: &str) -> String {
    if text == "–" { text } else { format!("{text} {unit}") }
}

fn text(text: &str) -> Panel {
    Panel::Text { text: text.into() }
}

fn names() -> [&'static str; 5] {
    [tr("Outdoor air"), tr("After heat recovery"), tr("Supply air"), tr("Extract air"), tr("Exhaust air")]
}

/// What happened to the air on its way.
fn process(dt: f64, dx: f64) -> &'static str {
    let (warmer, colder) = (dt >= 0.3, dt <= -0.3);
    let (wetter, dryer) = (dx >= 0.0002, dx <= -0.0002);
    match (warmer, colder, wetter, dryer) {
        (true, _, true, _) => tr("Heated and humidified"),
        (true, _, _, true) => tr("Heated and dried"),
        (true, ..) => tr("Heated"),
        (_, true, true, _) => tr("Cooled and humidified"),
        (_, true, _, true) => tr("Cooled and dried"),
        (_, true, ..) => tr("Cooled"),
        (_, _, true, _) => tr("Humidified"),
        (_, _, _, true) => tr("Dried"),
        _ => tr("Unchanged"),
    }
}

/// The channels of the request, made whole: values no air sensor can give are left out.
struct Channels<'a> {
    times: &'a [f64],
    given: BTreeMap<&'a str, Vec<f64>>,
    /// Inputs that had such values.
    doubted: Vec<&'a str>,
}

impl<'a> Channels<'a> {
    fn of(request: &'a Analyse, s: &Settings) -> Self {
        let mut doubted = Vec::new();
        let mut given = BTreeMap::new();
        for (id, samples) in &request.inputs {
            if samples.values.len() != request.times_s.len() {
                continue;
            }
            let (low, high, factor) = match id.as_str() {
                id if id.starts_with("t_") => (air::RANGE.0, air::RANGE.1, 1.),
                id if id.starts_with("rh_") => (0., 105., 1.),
                id if id.starts_with("v_") => (f64::MIN, f64::MAX, s.flow),
                id if id.starts_with("p_") => (f64::MIN, f64::MAX, s.fan),
                _ => (f64::MIN, f64::MAX, 1.),
            };
            let most = if id.starts_with("rh_") { 100. } else { f64::MAX };
            let mut outside = false;
            let values = samples.values.iter().map(|&v| {
                let sound = (low..=high).contains(&v);
                outside |= v.is_finite() && !sound;
                if sound { v.min(most) * factor } else { f64::NAN }
            });
            given.insert(id.as_str(), values.collect());
            if outside {
                doubted.push(id.as_str());
            }
        }
        Self { times: &request.times_s, given, doubted }
    }

    fn has(&self, id: &str) -> bool {
        self.given.get(id).is_some_and(|v| v.iter().any(|v| v.is_finite()))
    }

    /// The mean of a channel over some rows.
    fn mean(&self, id: &str, rows: std::ops::Range<usize>) -> f64 {
        let (mut sum, mut count) = (0., 0_u32);
        for v in self.given.get(id).into_iter().flat_map(|v| &v[rows.clone()]).filter(|v| v.is_finite()) {
            sum += v;
            count += 1;
        }
        sum / f64::from(count)
    }

    fn measured(&self, rows: std::ops::Range<usize>) -> Measured {
        let of = |id: &str| self.mean(id, rows.clone());
        let [out, rec, sup, ext] = HUMIDITIES.map(of);
        Measured {
            t: TEMPERATURES.map(of),
            rh: [out, rec, sup, ext, f64::NAN],
            flow: ["v_sup", "v_ext"].map(of),
            fan: ["p_sup", "p_ext"].map(of),
            filter: ["dp_out", "dp_ext"].map(of),
        }
    }

    /// The rows of the points over time.
    fn blocks(&self) -> Vec<std::ops::Range<usize>> {
        let size = self.times.len().div_ceil(POINTS).max(1);
        (0..self.times.len()).step_by(size).map(|n| n..(n + size).min(self.times.len())).collect()
    }
}

#[derive(Default)]
pub struct Ventilation;

impl Analysis for Ventilation {
    fn describe(&mut self, language: &str) -> Description {
        procerion_i18n::set_code(language);
        let input = |id: &str, name: &str, hint: &str, required: bool, usual: &[&str]| Input {
            id: id.into(),
            name: name.into(),
            hint: hint.into(),
            required,
            usual_names: usual.iter().map(|n| (*n).to_owned()).collect(),
        };
        let choices = |id: &str, name: &str, hint: &str, choices: &[(&str, &str)]| Setting {
            id: id.into(),
            name: name.into(),
            hint: hint.into(),
            standard: choices[0].0.into(),
            choices: choices.iter().map(|(value, name)| Choice { value: (*value).into(), name: (*name).into() }).collect(),
            range: None,
        };
        let setting = |id: &str, name: &str, hint: &str, standard: &str, range: (f64, f64)| Setting { id: id.into(), name: name.into(), hint: hint.into(), standard: standard.into(), choices: Vec::new(), range: Some(range) };
        let panel = |id: &str, name: &str| PanelInfo { id: id.into(), name: name.into() };
        let one = |id: &str| Layout::tabs([id]);
        let celsius = tr("In °C.");
        let percent = tr("In %. Without it no water is taken to be added or removed since the point before.");
        let flow = tr("In the unit chosen under the settings.");
        Description {
            format: FORMAT,
            max_samples: 40_000,
            fresh: false,
            field: Some(Field { id: "hvac".into(), name: tr("HVAC and building automation").into() }),
            inputs: vec![
                input("t_out", tr("Outdoor temperature"), celsius, true, &["tout", "toa", "toutdoor", "outdoortemp", "outdoortemperature", "utetemp", "utetemperatur", "aussentemp", "aussentemperatur", "rt901"]),
                input("t_rec", tr("Temperature after heat recovery"), tr("In °C, in the supply air before the coils: the efficiency of the heat recovery is read from it."), false, &["trec", "thr", "trecovery", "trecovered", "afterrecovery", "tgjenvinner", "ettergjenvinner", "twrg"]),
                input("t_sup", tr("Supply temperature"), celsius, false, &["tsup", "tsa", "tsupply", "supplytemp", "supplytemperature", "tilluft", "tilluftstemp", "tilluftstemperatur", "zuluft", "zulufttemperatur", "rt401"]),
                input("t_ext", tr("Extract temperature"), tr("In °C, from the rooms and before the heat recovery."), true, &["text", "tea", "textract", "extracttemp", "extracttemperature", "troom", "avtrekk", "avtrekkstemp", "avtrekkstemperatur", "abluft", "ablufttemperatur", "rt501"]),
                input("t_exh", tr("Exhaust temperature"), tr("In °C, after the heat recovery on its way out."), false, &["texh", "teh", "texhaust", "exhausttemp", "exhausttemperature", "avkast", "avkasttemp", "avkasttemperatur", "fortluft", "fortlufttemperatur"]),
                input("rh_out", tr("Outdoor humidity"), tr("In %. The moist air diagram needs it."), false, &["rhout", "rhoa", "rhoutdoor", "outdoorhumidity", "utefukt", "aussenfeuchte"]),
                input("rh_rec", tr("Humidity after heat recovery"), tr("In %. Only needed when the heat recovery moves water too, such as a rotary one."), false, &["rhrec", "rhhr", "rhrecovery", "rhrecovered"]),
                input("rh_sup", tr("Supply humidity"), percent, false, &["rhsup", "rhsa", "rhsupply", "supplyhumidity", "tilluftsfukt", "zuluftfeuchte"]),
                input("rh_ext", tr("Extract humidity"), tr("In %. The moist air diagram needs it."), false, &["rhext", "rhea", "rhextract", "rhroom", "extracthumidity", "avtrekksfukt", "abluftfeuchte"]),
                input("v_sup", tr("Supply airflow"), flow, false, &["vsup", "vsa", "vsupply", "qsup", "supplyflow", "supplyairflow", "tilluftsmengde", "zuluftmenge"]),
                input("v_ext", tr("Extract airflow"), flow, false, &["vext", "vea", "vextract", "qext", "extractflow", "extractairflow", "avtrekksmengde", "abluftmenge"]),
                input("p_sup", tr("Supply fan power"), flow, false, &["psup", "psa", "psupply", "psupplyfan", "supplyfanpower"]),
                input("p_ext", tr("Extract fan power"), flow, false, &["pext", "pea", "pextract", "pextractfan", "extractfanpower"]),
                input("dp_out", tr("Outdoor air filter"), tr("The pressure drop in Pa."), false, &["dpout", "dpoa", "dpsup", "dpfiltersup", "dpfilterout", "filtersup"]),
                input("dp_ext", tr("Extract air filter"), tr("The pressure drop in Pa."), false, &["dpext", "dpea", "dpfilterext", "filterext"]),
            ],
            settings: vec![
                choices("diagram", tr("Diagram"), tr("The same air both ways: temperature along the bottom, or upright as in the Mollier diagram."), &[("tx", tr("Temperature along the bottom")), ("mollier", tr("Mollier, temperature upright"))]),
                setting("pressure", tr("Air pressure [hPa]"), tr("At the plant, not reduced to sea level: some 12 hPa less for each 100 m up."), "1013.25", (500., 1100.)),
                setting("mean", tr("Mean over [s]"), tr("The moment shown is the mean of the samples this long before it, so noise does not move the points."), "10", (0., 3600.)),
                choices("flow_unit", tr("Unit of the airflow"), "", &[("m³/h", "m³/h"), ("m³/s", "m³/s"), ("l/s", "l/s")]),
                choices("flow_at", tr("The airflow is for"), tr("Whether the transmitter shows the volume at the air's own temperature, or for standard air of 1.2 kg/m³."), &[("actual", tr("Air as it is")), ("standard", tr("Standard air, 1.2 kg/m³"))]),
                choices("fan_unit", tr("Unit of the fan power"), "", &[("kW", "kW"), ("W", "W")]),
                setting("filter_limit", tr("Filter limit [Pa]"), tr("The pressure drop to change the filters at. 0: none."), "0", (0., 5000.)),
            ],
            panels: vec![
                panel("diagram", tr("Moist air")),
                panel("air", tr("Properties of the air")),
                panel("processes", tr("What happens to the air")),
                panel("figures", tr("Key figures")),
                panel("unit", tr("Heat and air")),
                panel("temperatures", tr("Temperatures")),
                panel("humidity", tr("Relative humidity")),
                panel("dew", tr("Dew point")),
                panel("recovery", tr("Heat recovery")),
                panel("heat", tr("Heat to the supply air")),
                panel("flows", tr("Airflow")),
                panel("fans", tr("Fans")),
                panel("filters", tr("Filters")),
                panel("filter_curve", tr("Filters against airflow")),
            ],
            views: vec![
                View {
                    id: "air".into(),
                    name: tr("Moist air").into(),
                    icon: "drop".into(),
                    hint: tr("The air through the unit in the moist air diagram, with water content, dew point, enthalpy and wet bulb").into(),
                    seconds: Some(600.),
                    layout: Layout::beside(
                        0.58,
                        Layout::stacked(0.68, one("diagram"), Layout::tabs(["temperatures", "humidity", "dew"])),
                        Layout::stacked(0.5, one("air"), Layout::tabs(["processes", "figures"])),
                    ),
                },
                View {
                    id: "ahu".into(),
                    name: tr("Air handling unit").into(),
                    icon: "fan".into(),
                    hint: tr("Heat recovery, heat after it, airflow, fans and filters").into(),
                    seconds: Some(3600.),
                    layout: Layout::stacked(
                        0.13,
                        one("figures"),
                        Layout::beside(
                            0.36,
                            Layout::stacked(0.55, one("unit"), Layout::tabs(["diagram", "processes"])),
                            Layout::stacked(
                                0.5,
                                Layout::beside(0.5, one("temperatures"), one("recovery")),
                                Layout::beside(0.5, Layout::tabs(["heat", "flows"]), Layout::tabs(["fans", "filters", "filter_curve"])),
                            ),
                        ),
                    ),
                },
            ],
        }
    }

    fn analyse(&mut self, request: &Analyse) -> Result<Report, String> {
        procerion_i18n::set_code(&request.language);
        let s = Settings::of(request);
        let c = Channels::of(request, &s);
        let times = c.times;
        if !c.has("t_out") || !c.has("t_ext") {
            return Err(tr("The outdoor and the extract temperature have no samples yet, or are no temperatures of air: press Record, or look at the channels.").into());
        }
        // The moment looked at, and the samples its means are over.
        let last = request.at_s.map_or(times.len() - 1, |at| times.partition_point(|t| *t <= at).saturating_sub(1));
        let first = times.partition_point(|t| *t < times[last] - s.mean_s).min(last);
        let measured = c.measured(first..last + 1);
        let now = Unit::of(&measured, s.pressure, s.standard);

        let blocks = c.blocks();
        let t: Vec<f64> = blocks.iter().map(|b| c.mean_time(b)).collect();
        let over: Vec<(Measured, Unit)> = blocks
            .into_iter()
            .map(|rows| {
                let m = c.measured(rows);
                (m, Unit::of(&m, s.pressure, s.standard))
            })
            .collect();

        let mut panels = BTreeMap::new();
        let mut add = |id: &str, panel: Panel| {
            panels.insert(id.to_owned(), panel);
        };
        air_panels(&now, &t, &over, &s, &mut add);
        add("figures", figures(&measured, &now, &s));
        add("unit", balance(&measured, &now, &s));
        series(&t, &over, &measured, &now, &s, &mut add);

        let mut message = Vec::new();
        if !c.doubted.is_empty() {
            let inputs = self.describe(&request.language).inputs;
            let doubted: Vec<&str> = inputs.iter().filter(|i| c.doubted.contains(&i.id.as_str())).map(|i| i.name.as_str()).collect();
            message.push(format("Values no air can have are left out: {}.", &[&doubted.join(", ")]));
        }
        if now.air.iter().any(|a| a.assumed && a.x.is_finite()) {
            message.push(tr("≈: humidity not measured there, but followed from the point before.").to_owned());
        }
        Ok(Report { message: message.join(" "), panels, ..Default::default() })
    }
}

impl Channels<'_> {
    fn mean_time(&self, rows: &std::ops::Range<usize>) -> f64 {
        (self.times[rows.start] + self.times[rows.end - 1]) / 2.
    }
}

fn air_panels(now: &Unit, t: &[f64], over: &[(Measured, Unit)], s: &Settings, add: &mut impl FnMut(&str, Panel)) {
    let p = s.pressure;
    let rows = now.air.iter().zip(names()).zip(COLORS).filter(|((a, _), _)| a.t.is_finite()).map(|((a, name), color)| {
        let sign = if a.assumed && a.x.is_finite() { "≈ " } else { "" };
        let known = |v: f64, decimals: usize| if v.is_finite() { format!("{sign}{}", fixed(v, decimals)) } else { "–".into() };
        Row {
            color: Some(color),
            cells: vec![
                name.into(),
                fixed(a.t, 1),
                known(a.rh(p), 1),
                known(1000. * a.x, 2),
                known(air::dew_point(a.x, p), 1),
                known(air::enthalpy(a.t, a.x), 1),
                known(air::wet_bulb(a.t, a.x, p), 1),
            ],
        }
    });
    let columns = [tr("Point"), "T [°C]", tr("RH [%]"), "x [g/kg]", tr("Dew point [°C]"), "h [kJ/kg]", tr("Wet bulb [°C]")];
    add("air", Panel::Table(Table { columns: columns.map(str::to_owned).into(), rows: rows.collect() }));

    // The way the air takes. The rooms are the way from supply to extract.
    let [outdoor, recovered, supply, extract, exhaust] = now.air;
    let mut ways: Vec<(String, Air, Air, f64)> = Vec::new();
    let names = names();
    let mut way = |from: usize, to: usize, mass: f64| {
        if now.air[from].t.is_finite() && now.air[to].t.is_finite() {
            ways.push((format!("{} → {}", names[from], names[to]), now.air[from], now.air[to], mass));
        }
    };
    if recovered.t.is_finite() {
        way(OUTDOOR, RECOVERED, now.mass[0]);
        way(RECOVERED, SUPPLY, now.mass[0]);
    } else {
        way(OUTDOOR, SUPPLY, now.mass[0]);
    }
    way(SUPPLY, EXTRACT, now.mass[0]);
    way(EXTRACT, EXHAUST, now.mass[1]);
    let rows = ways.iter().map(|(name, from, to, mass)| {
        let (dt, dx) = (to.t - from.t, to.x - from.x);
        let dh = air::enthalpy(to.t, to.x) - air::enthalpy(from.t, from.x);
        Row { color: None, cells: vec![name.clone(), process(dt, dx).into(), signed(dt, 1), signed(1000. * dx, 2), signed(dh, 1), signed(mass * dh, 1), signed(mass * dx * 3600., 1)] }
    });
    let columns = [tr("From → to"), tr("The air is"), "ΔT [K]", "Δx [g/kg]", "Δh [kJ/kg]", tr("Heat [kW]"), tr("Water [kg/h]")];
    add("processes", Panel::Table(Table { columns: columns.map(str::to_owned).into(), rows: rows.collect() }));

    let known = |a: &Air| a.t.is_finite() && a.x.is_finite();
    if !now.air.iter().any(known) {
        return add("diagram", text(tr("The moist air diagram needs the humidity of the outdoor or the extract air as well.")));
    }
    // Everything in view fits, in whole steps.
    let points = || over.iter().map(|(_, u)| u).chain([now]).flat_map(|u| u.air).filter(known);
    let low = ((points().map(|a| a.t).fold(f64::INFINITY, f64::min) - 3.) / 5.).floor() * 5.;
    let high = ((points().map(|a| a.t).fold(f64::NEG_INFINITY, f64::max) + 3.) / 5.).ceil() * 5.;
    let most = ((points().map(|a| 1000. * a.x).fold(0., f64::max) * 1.3).max(8.) / 2.).ceil() * 2.;
    let mut chart = background(low, high, most, s);
    let place = |a: &Air| if s.mollier { (1000. * a.x, a.t) } else { (a.t, 1000. * a.x) };
    for (n, name) in names.iter().enumerate() {
        let (mut x, mut y, mut at) = (Vec::new(), Vec::new(), Vec::new());
        for (t, (_, u)) in t.iter().zip(over).filter(|(_, (_, u))| known(&u.air[n])) {
            let (a, b) = place(&u.air[n]);
            x.push(a);
            y.push(b);
            at.push(*t);
        }
        if !x.is_empty() {
            chart.curves.push(Curve { name: (*name).into(), color: Some(COLORS[n]), dots: true, x, y, times_s: at, ..Default::default() });
        }
    }
    let arrows = [(outdoor, recovered, 1), (if recovered.t.is_finite() { recovered } else { outdoor }, supply, 2), (extract, exhaust, 4)];
    for (from, to, n) in arrows.iter().filter(|(from, to, _)| known(from) && known(to)) {
        let ((x0, y0), (x1, y1)) = (place(from), place(to));
        chart.curves.push(Curve { color: Some(COLORS[*n]), arrow: true, x: vec![x0, x1], y: vec![y0, y1], ..Default::default() });
    }
    for (n, a) in now.air.iter().enumerate().filter(|(_, a)| known(a)) {
        let (x, y) = place(a);
        let sign = if a.assumed { "≈ " } else { "" };
        chart.marks.push(Mark { text: format!("{}\n{} °C · {sign}{} %", names[n], fixed(a.t, 1), fixed(a.rh(p), 0)), color: COLORS[n], x, y, ..Default::default() });
    }
    add("diagram", Panel::Chart(chart));
}

/// The lines of equal relative humidity and enthalpy, from `low` to `high` °C and to `most` g/kg.
fn background(low: f64, high: f64, most: f64, s: &Settings) -> Chart {
    let p = s.pressure;
    let temperature = ChartAxis { name: "T [°C]".into(), range: Some([low, high]), log: false };
    let water = ChartAxis { name: "x [g/kg]".into(), range: Some([0., most]), log: false };
    let curve = |label: String, points: Vec<(f64, f64)>, full: bool| {
        let (t, x): (Vec<f64>, Vec<f64>) = points.into_iter().unzip();
        let (x, y) = if s.mollier { (x, t) } else { (t, x) };
        Curve { name: if full { label.clone() } else { String::new() }, color: full.then_some(4), dashed: false, label, x, y, ..Default::default() }
    };
    let mut curves = Vec::new();
    for rh in (10..=100).step_by(10) {
        let mut points = Vec::new();
        for n in 0..=100 {
            let t = low + (high - low) * f64::from(n) / 100.;
            let x = 1000. * air::water(t, f64::from(rh), p);
            if x > most {
                // The last one ends on the edge of the diagram.
                if let Some(&(t0, x0)) = points.last() {
                    points.push((t0 + (t - t0) * (most - x0) / (x - x0), most));
                }
                break;
            }
            points.push((t, x));
        }
        curves.push(curve(format!("{rh} %"), points, rh == 100));
    }
    let (from, to) = (air::enthalpy(low, 0.), air::enthalpy(high, most / 1000.));
    let step = if to - from > 120. { 20. } else { 10. };
    let mut h = (from / step).ceil() * step;
    while h <= to {
        // From dry air up to where it is saturated, in the diagram.
        let points: Vec<(f64, f64)> = (0..=40)
            .map(|n| most * f64::from(n) / 40.)
            .map(|x| (air::temperature(h, x / 1000.), x))
            .filter(|(t, x)| (low..=high).contains(t) && air::humidity(*t, x / 1000., p) <= 100.)
            .collect();
        if points.len() > 1 {
            curves.push(Curve { dashed: true, ..curve(format!("{h:.0} kJ/kg"), points, false) });
        }
        h += step;
    }
    let (x, y) = if s.mollier { (water, temperature) } else { (temperature, water) };
    Chart { x, y, y_right: !s.mollier, curves, ..Default::default() }
}

fn figures(m: &Measured, now: &Unit, s: &Settings) -> Panel {
    let card = |name: &str, text: String, level: Level, hint: &str| ValueCard { name: name.into(), text, level, hint: hint.into() };
    let mut values = vec![
        card(tr("Efficiency of the heat recovery"), with_unit(fixed(now.supply_share, 1), "%"), Level::Normal, tr("How much of the difference between extract and outdoor air the supply air got back. A dash: a temperature is missing, or they are less than 5 K apart.")),
        card(tr("Heat recovered"), with_unit(number(now.recovered), "kW"), Level::Normal, tr("What the heat recovery gave the supply air. It needs the supply airflow.")),
        card(if now.coil < 0. { tr("Cooling after it") } else { tr("Heating after it") }, with_unit(number(now.coil.abs()), "kW"), Level::Normal, tr("From the heat recovery to the supply air: coils, and the fan when it stands between them.")),
        card(tr("SFP, both fans"), with_unit(number(now.sfp), "kW/(m³/s)"), Level::Normal, tr("The power of both fans over the larger airflow.")),
        card(tr("Supply over extract"), with_unit(signed(now.balance, 1), "%"), Level::Normal, tr("How much more is supplied than extracted.")),
    ];
    if s.filter_limit > 0. {
        let worst = m.filter[0].max(m.filter[1]);
        values.push(card(tr("Highest filter"), with_unit(number(worst), "Pa"), if worst > s.filter_limit { Level::Warning } else { Level::Good }, tr("The larger pressure drop of the two filters. It falls with the airflow, so compare at the same airflow.")));
    }
    if now.frost {
        values.push(card(tr("Heat recovery"), tr("Frost risk").into(), Level::Warning, tr("The exhaust air is below 0 °C and below the dew point of the extract air, so water freezes there.")));
    }
    Panel::Values(Values { values, actions: Vec::new() })
}

fn balance(m: &Measured, now: &Unit, s: &Settings) -> Panel {
    let kw = |v: f64| with_unit(number(v), "kW");
    let share = |v: f64| with_unit(fixed(v, 1), "%");
    let flow = |v: f64| with_unit(number(v / s.flow), &s.flow_unit);
    let pa = |v: f64| with_unit(number(v), "Pa");
    let rows = [
        (tr("Efficiency after the supply air"), share(now.supply_share)),
        (tr("Efficiency after the exhaust air"), share(now.exhaust_share)),
        (tr("Efficiency for water"), share(now.water_share)),
        (tr("Given to the supply air"), kw(now.recovered)),
        (tr("Taken from the extract air"), kw(now.taken)),
        (tr("Heating (−: cooling) after it"), kw(now.coil)),
        (tr("Supply airflow"), flow(m.flow[0])),
        (tr("Extract airflow"), flow(m.flow[1])),
        (tr("Supply over extract"), with_unit(signed(now.balance, 1), "%")),
        (tr("Supply fan power"), kw(m.fan[0])),
        (tr("Extract fan power"), kw(m.fan[1])),
        (tr("SFP, both fans"), with_unit(number(now.sfp), "kW/(m³/s)")),
        (tr("Outdoor air filter"), pa(m.filter[0])),
        (tr("Extract air filter"), pa(m.filter[1])),
    ];
    // What there are no channels for is left out.
    let rows = rows.into_iter().filter(|(_, v)| v != "–").map(|(name, v)| Row { color: None, cells: vec![name.into(), v] });
    Panel::Table(Table { columns: vec![tr("Quantity").into(), tr("Value").into()], rows: rows.collect() })
}

fn series(t: &[f64], over: &[(Measured, Unit)], m: &Measured, now: &Unit, s: &Settings, add: &mut impl FnMut(&str, Panel)) {
    type Of<'a> = &'a dyn Fn(&Measured, &Unit) -> f64;
    let line = |name: &str, color: u32, unit: &str, decimals: usize, of: Of| {
        let y: Vec<f64> = over.iter().map(|(m, u)| of(m, u)).collect();
        let found = y.iter().any(|v| v.is_finite());
        found.then(|| Line { name: name.into(), color, value: with_unit(fixed(of(m, now), decimals), unit), x: t.to_vec(), y, ..Default::default() })
    };
    let plot = |y_name: &str, least: f64, from_zero: bool, lines: Vec<Option<Line>>, missing: &str| {
        let lines: Vec<Line> = lines.into_iter().flatten().collect();
        if lines.is_empty() {
            return text(missing);
        }
        let right = lines.iter().any(|l| l.right).then(|| Axis { name: "kW/(m³/s)".into(), from_zero: true, least: 1. });
        Panel::Lines(Lines { y_name: y_name.into(), time: true, from_zero, least, right, lines, ..Default::default() })
    };
    let names = names();
    let of_air = |unit: &str, of: &dyn Fn(&Air) -> f64| (0..5).map(|n| line(names[n], COLORS[n], unit, 1, &|_, u| of(&u.air[n]))).collect::<Vec<_>>();
    let p = s.pressure;
    let humidity = tr("Choose the channels for relative humidity.");
    add("temperatures", plot("T [°C]", 2., false, of_air("°C", &|a| a.t), ""));
    add("humidity", plot(tr("RH [%]"), 10., false, of_air("%", &|a| a.rh(p)), humidity));
    add("dew", plot("T [°C]", 2., false, of_air("°C", &|a| air::dew_point(a.x, p)), humidity));
    let shares = vec![
        line(tr("After the supply air"), 1, "%", 1, &|_, u| u.supply_share),
        line(tr("After the exhaust air"), 5, "%", 1, &|_, u| u.exhaust_share),
        line(tr("For water"), 0, "%", 1, &|_, u| u.water_share),
    ];
    add("recovery", plot("%", 10., true, shares, tr("Choose the temperature after the heat recovery, or the exhaust temperature. It must be 5 K colder or warmer outside than inside.")));
    let heat = vec![
        line(tr("Heat recovered"), 3, "kW", 2, &|_, u| u.recovered),
        line(tr("Taken from the extract air"), 5, "kW", 2, &|_, u| u.taken),
        line(tr("Heating (−: cooling) after it"), 1, "kW", 2, &|_, u| u.coil),
    ];
    let flows = tr("Choose the channels for airflow.");
    add("heat", plot("kW", 0.5, true, heat, flows));
    let sides = [tr("Supply air"), tr("Extract air")];
    let shown = [0, 1].map(|n| line(sides[n], SIDES[n], &s.flow_unit, if s.flow_unit == "m³/s" { 2 } else { 0 }, &|m, _| m.flow[n] / s.flow)).into();
    add("flows", plot(&s.flow_unit, 0., true, shown, flows));
    let mut fans: Vec<Option<Line>> = [0, 1].map(|n| line(sides[n], SIDES[n], "kW", 2, &|m, _| m.fan[n])).into();
    fans.push(line("SFP", 0, "", 2, &|_, u| u.sfp).map(|l| Line { right: true, dashed: true, ..l }));
    add("fans", plot("kW", 0., true, fans, tr("Choose the channels for the power of the fans.")));

    let filters = [tr("Outdoor air filter"), tr("Extract air filter")];
    let missing = tr("Choose the channels for the pressure drop of the filters.");
    let mut panel = plot("Pa", 0., true, [0, 1].map(|n| line(filters[n], SIDES[n], "Pa", 0, &|m, _| m.filter[n])).into(), missing);
    if let (Panel::Lines(l), true) = (&mut panel, s.filter_limit > 0.) {
        l.bands.push(Band { name: tr("Change").into(), color: 1, x: None, y: Some([s.filter_limit, s.filter_limit]) });
    }
    add("filters", panel);
    // A clean filter and a dirty one are two curves here, whatever the airflow was.
    let mut curves = Vec::new();
    let mut marks = Vec::new();
    for n in 0..2 {
        let rows: Vec<(f64, f64, f64)> = t.iter().zip(over).map(|(t, (m, _))| (*t, m.flow[n] / s.flow, m.filter[n])).filter(|(_, v, dp)| v.is_finite() && dp.is_finite()).collect();
        if !rows.is_empty() {
            curves.push(Curve { name: filters[n].into(), color: Some(SIDES[n]), dots: true, x: rows.iter().map(|r| r.1).collect(), y: rows.iter().map(|r| r.2).collect(), times_s: rows.iter().map(|r| r.0).collect(), ..Default::default() });
            marks.push(Mark { text: String::new(), color: SIDES[n], ring: true, x: m.flow[n] / s.flow, y: m.filter[n], ..Default::default() });
        }
    }
    if curves.is_empty() {
        return add("filter_curve", text(tr("Choose the channels for airflow and for the pressure drop of the filters.")));
    }
    let top = |of: &dyn Fn(&Curve) -> &Vec<f64>| Some([0., curves.iter().flat_map(of).copied().fold(1e-3, f64::max) * 1.15]);
    let (x, y) = (ChartAxis { name: s.flow_unit.clone(), range: top(&|c| &c.x), log: false }, ChartAxis { name: "Pa".into(), range: top(&|c| &c.y), log: false });
    add("filter_curve", Panel::Chart(Chart { x, y, curves, marks, ..Default::default() }));
}

#[cfg(test)]
mod tests;
