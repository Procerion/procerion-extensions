use super::*;
use plc_runtime_client::analysis::Samples;

fn near(value: f64, wanted: f64, by: f64) {
    assert!((value - wanted).abs() <= by, "{value} is not {wanted}");
}

/// A cold day: -5 °C and 85 % outside, 22 °C and 40 % inside, 3 m³/s of standard air.
const COLD: [(&str, f64); 14] = [
    ("t_out", -5.),
    ("t_rec", 16.),
    ("t_sup", 20.),
    ("t_ext", 22.),
    ("t_exh", 3.),
    ("rh_out", 85.),
    ("rh_ext", 40.),
    ("v_sup", 10_800.),
    ("v_ext", 11_340.),
    ("p_sup", 2.5),
    ("p_ext", 2.2),
    ("dp_out", 90.),
    ("dp_ext", 120.),
    ("rh_rec", f64::NAN),
];

fn request(values: &[(&str, f64)], settings: &[(&str, &str)]) -> Analyse {
    let times: Vec<f64> = (0..1200).map(f64::from).collect();
    Analyse {
        id: 1,
        language: "en".into(),
        settings: settings.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect(),
        inputs: values.iter().map(|(id, v)| ((*id).to_owned(), Samples { name: format!("AHU.{id}"), values: vec![*v; times.len()], ..Default::default() })).collect(),
        times_s: times,
        ..Default::default()
    }
}

fn analyse(request: &Analyse) -> Report {
    let report = Ventilation.analyse(request).unwrap();
    report.check().unwrap();
    report
}

fn row(report: &Report, id: &str, name: &str) -> Vec<String> {
    let Panel::Table(t) = &report.panels[id] else { panic!("{id}") };
    t.rows.iter().find(|r| r.cells[0].starts_with(name)).unwrap_or_else(|| panic!("no {name} in {id}")).cells.clone()
}

fn chart(report: &Report, id: &str) -> Chart {
    match &report.panels[id] {
        Panel::Chart(c) => c.clone(),
        other => panic!("{id}: {other:?}"),
    }
}

#[test]
fn a_cold_day_has_the_heat_worked_out_by_hand() {
    let report = analyse(&request(&COLD, &[("flow_at", "standard")]));
    // 21 of 27 K, and 19 of 27 K.
    assert_eq!(row(&report, "unit", "Efficiency after the supply air")[1], "77.8 %");
    assert_eq!(row(&report, "unit", "Efficiency after the exhaust air")[1], "70.4 %");
    // 3 m³/s · 1.2 kg/m³ with 2.10 g/kg: 3.592 kg/s of dry air · 1.0099 kJ/(kg·K) · 21 K.
    assert_eq!(row(&report, "unit", "Given to the supply air")[1], "76.19 kW");
    assert_eq!(row(&report, "unit", "Heating")[1], "14.51 kW");
    // 4.7 kW over 3.15 m³/s, and 3 of 3.15 m³/s.
    assert_eq!(row(&report, "unit", "SFP")[1], "1.49 kW/(m³/s)");
    assert_eq!(row(&report, "unit", "Supply over extract")[1], "-4.8 %");
    // The water stays with the air when it is only heated.
    let after = row(&report, "air", "After heat recovery");
    assert_eq!((after[1].as_str(), after[3].as_str()), ("16.0", "≈ 2.10"));
    near(after[2].trim_start_matches("≈ ").parse().unwrap(), 18.8, 0.2);
    assert_eq!(row(&report, "processes", "Outdoor air")[1..4], ["Heated", "+21.0", "0.00"]);
    // 40 % at 22 °C has its dew point at 7.8 °C: at 3 °C some of the water has condensed.
    assert_eq!(row(&report, "air", "Extract air")[4], "7.8");
    assert_eq!(row(&report, "air", "Exhaust air")[2], "≈ 100.0");
    assert_eq!(row(&report, "processes", "Extract air")[1], "Cooled and dried");
    assert!(report.message.starts_with('≈'));
}

#[test]
fn a_rotary_wheel_moves_water_too() {
    let mut values = COLD;
    values[13].1 = 40.;
    let report = analyse(&request(&values, &[]));
    let share: f64 = row(&report, "unit", "Efficiency for water")[1].trim_end_matches(" %").parse().unwrap();
    // 40 % at 16 °C is 4.50 g/kg, between 2.10 outside and 6.56 inside.
    near(share, 100. * (4.50 - 2.10) / (6.56 - 2.10), 1.);
    assert_eq!(row(&report, "processes", "Outdoor air")[1], "Heated and humidified");
    assert!(!row(&report, "air", "After heat recovery")[3].starts_with('≈'));
}

#[test]
fn cold_air_is_heavier_than_standard_air() {
    let heat = |settings: &[(&str, &str)]| row(&analyse(&request(&COLD, settings)), "unit", "Given")[1].trim_end_matches(" kW").parse::<f64>().unwrap();
    // The flow is at 20 °C, where a cubic metre is 1.2 kg.
    near(heat(&[]) / heat(&[("flow_at", "standard")]), 1., 0.005);
    // A thousand metres up there is an eighth less air in it.
    near(heat(&[("pressure", "898.7")]) / heat(&[]), 898.7 / 1013.25, 0.002);
    near(heat(&[("flow_unit", "l/s")]) / heat(&[]), 3.6, 0.001);
}

#[test]
fn what_is_not_known_is_not_told() {
    // A mild day: 3 K between outside and inside say nothing of the heat recovery.
    let mut values = COLD;
    (values[0].1, values[1].1) = (19., 21.);
    let report = analyse(&request(&values, &[]));
    let Panel::Values(v) = &report.panels["figures"] else { panic!() };
    assert_eq!(v.values[0].text, "–");
    // Temperatures alone.
    let report = analyse(&request(&[("t_out", -5.), ("t_ext", 22.)], &[]));
    assert!(matches!(&report.panels["diagram"], Panel::Text { .. }) && matches!(&report.panels["flows"], Panel::Text { .. }));
    assert_eq!(row(&report, "air", "Outdoor air")[2], "–");
    // A broken sensor is left out, and said.
    let mut values = COLD;
    values[2].1 = 850.;
    let report = analyse(&request(&values, &[]));
    assert!(report.message.contains("left out: Supply temperature."), "{}", report.message);
    assert!(Ventilation.analyse(&request(&[("t_out", 850.), ("t_ext", 22.)], &[])).is_err());
}

#[test]
fn frost_and_dirty_filters_are_told() {
    let mut values = COLD;
    values[4].1 = -2.;
    let report = analyse(&request(&values, &[("filter_limit", "100")]));
    let Panel::Values(v) = &report.panels["figures"] else { panic!() };
    let warnings: Vec<&str> = v.values.iter().filter(|v| v.level == Level::Warning).map(|v| v.text.as_str()).collect();
    assert_eq!(warnings, ["120.0 Pa", "Frost risk"]);
    let Panel::Lines(l) = &report.panels["filters"] else { panic!() };
    assert_eq!(l.bands[0].y, Some([100., 100.]));
}

#[test]
fn the_diagram_has_the_air_in_it_both_ways() {
    let report = analyse(&request(&COLD, &[]));
    let c = chart(&report, "diagram");
    assert!(c.y_right && c.marks.len() == 5);
    let x = &c.marks[0];
    near(x.x, -5., 1e-9);
    near(x.y, 2.10, 0.01);
    // At 20 °C the 100 % line is at 14.7 g/kg.
    let full = c.curves.iter().find(|c| c.label == "100 %").unwrap();
    let n = full.x.iter().position(|t| (t - 20.).abs() < 1e-9).map(|n| full.y[n]);
    assert!(n.is_none_or(|x| (x - 14.7).abs() < 0.05));
    // Nothing leaves the diagram.
    let ([low, high], [_, most]) = (c.x.range.unwrap(), c.y.range.unwrap());
    assert!(c.curves.iter().all(|l| l.x.iter().all(|t| (low..=high + 1e-9).contains(t)) && l.y.iter().all(|x| (0. ..=most + 1e-9).contains(x))));
    // Each enthalpy line has the same enthalpy all along.
    for l in c.curves.iter().filter(|c| c.label.ends_with("kJ/kg")) {
        let h: f64 = l.label.trim_end_matches(" kJ/kg").parse().unwrap();
        l.x.iter().zip(&l.y).for_each(|(t, x)| near(air::enthalpy(*t, x / 1000.), h, 1e-9));
    }
    let turned = chart(&analyse(&request(&COLD, &[("diagram", "mollier")])), "diagram");
    assert!(!turned.y_right && turned.x.name == "x [g/kg]");
    assert_eq!((turned.marks[0].x, turned.marks[0].y), (c.marks[0].y, c.marks[0].x));
}

#[test]
fn cursor_a_and_the_mean_choose_the_moment() {
    let mut ask = request(&COLD, &[("mean", "0")]);
    // The heat recovery stops half way: the air after it is as cold as outside.
    ask.inputs.get_mut("t_rec").unwrap().values[600..].fill(-5.);
    let share = |ask: &Analyse| row(&analyse(ask), "unit", "Efficiency after the supply air")[1].clone();
    assert_eq!(share(&ask), "0.0 %");
    ask.at_s = Some(100.);
    assert_eq!(share(&ask), "77.8 %");
    // Half of each over the ten seconds around the stop.
    ask.at_s = Some(604.);
    ask.settings.insert("mean".into(), "9".into());
    assert_eq!(share(&ask), "38.9 %");
    let Panel::Lines(l) = &analyse(&ask).panels["recovery"] else { panic!() };
    near(l.lines[0].y[0], 77.8, 0.1);
    near(*l.lines[0].y.last().unwrap(), 0., 1e-9);
}

#[test]
fn it_describes_itself_and_answers_a_large_request() {
    for language in ["en", "nb", "de", "fr"] {
        Ventilation.describe(language).check().unwrap();
    }
    let mut ask = request(&COLD, &[]);
    ask.times_s = (0..40_000).map(|n| f64::from(n) / 10.).collect();
    ask.inputs.values_mut().for_each(|c| c.values = vec![c.values[0]; 40_000]);
    analyse(&ask);
    let described = Ventilation.describe("en");
    for panel in &described.panels {
        assert!(analyse(&ask).panels.contains_key(&panel.id), "{}", panel.id);
    }
}

#[test]
fn every_translated_text_has_a_row() {
    procerion_i18n::validate(CATALOG).unwrap();
    let source = include_str!("lib.rs");
    let mut wanted: Vec<&str> = Vec::new();
    for call in ["tr(", "(format("] {
        for (at, _) in source.match_indices(call) {
            if let Some(rest) = source[at + call.len()..].trim_start().strip_prefix('"') {
                wanted.push(rest.split('"').next().unwrap());
            }
        }
    }
    assert!(wanted.len() > 90, "{}", wanted.len());
    let keys: Vec<&str> = CATALOG.lines().filter_map(|l| l.split('\t').nth(1)).collect();
    let missing: std::collections::BTreeSet<&&str> = wanted.iter().filter(|w| !keys.contains(w)).collect();
    assert!(missing.is_empty(), "{missing:#?}");
    let unused: Vec<&&str> = keys.iter().filter(|k| !wanted.contains(k)).collect();
    assert!(unused.is_empty(), "{unused:#?}");
}
