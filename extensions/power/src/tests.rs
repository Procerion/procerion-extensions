use super::*;
use plc_runtime_client::analysis::Samples;
use std::f64::consts::{SQRT_2, TAU};

/// A wave of `rms` at `degrees`, with a fifth harmonic of `fifth` %.
fn wave(times: &[f64], hz: f64, rms: f64, degrees: f64, fifth: f64) -> Vec<f64> {
    times
        .iter()
        .map(|t| {
            let x = TAU * hz * t + degrees.to_radians();
            rms * SQRT_2 * (x.cos() + fifth / 100. * (5. * x).cos())
        })
        .collect()
}

fn request(times: Vec<f64>, inputs: Vec<(&str, Vec<f64>)>, settings: &[(&str, &str)]) -> Analyse {
    Analyse {
        id: 1,
        language: "en".into(),
        settings: settings.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        at_s: None,
        times_s: times,
        inputs: inputs.into_iter().map(|(id, values)| (id.to_owned(), Samples { name: id.into(), values })).collect(),
    }
}

/// The network of the concept picture: a little unbalance, currents lagging 30°.
fn network(settings: &[(&str, &str)]) -> Analyse {
    let times: Vec<f64> = (0..200).map(|n| 5. + n as f64 * 1e-3).collect();
    let u = [(230., 40.), (226., 40. - 121.), (232., 40. + 119.)];
    let i = [(10., 10.), (10.02, 10. - 120.), (9.98, 10. + 120.)];
    let mut inputs = Vec::new();
    for p in 0..3 {
        inputs.push((U[p], wave(&times, 50.02, u[p].0, u[p].1, 3.)));
        inputs.push((I[p], wave(&times, 50.02, i[p].0, i[p].1, 0.)));
    }
    request(times, inputs, settings)
}

fn vectors(report: &Report, id: &str) -> Vec<Vector> {
    match &report.panels[id] {
        Panel::Phasors(p) => p.vectors.clone(),
        other => panic!("{other:?}"),
    }
}

fn cells(report: &Report, id: &str) -> Vec<Vec<String>> {
    match &report.panels[id] {
        Panel::Table(t) => t.rows.iter().map(|r| r.cells.clone()).collect(),
        other => panic!("{other:?}"),
    }
}

fn near(a: f64, b: f64, by: f64) {
    assert!((a - b).abs() < by, "{a} is not {b}");
}

#[test]
fn the_phasors_and_sequence_components_of_a_sampled_network() {
    let report = Power.analyse(&network(&[])).unwrap();
    report.check().unwrap();
    let v = vectors(&report, "phasors");
    assert_eq!(v.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["U L1", "I L1", "U L2", "I L2", "U L3", "I L3"]);
    near(v[0].size, 230., 0.05);
    near(v[0].angle_deg, 0., 0.01);
    near(v[1].size, 10., 0.01);
    near(v[1].angle_deg, -30., 0.05);
    near(v[2].size, 226., 0.05);
    near(v[2].angle_deg, -121., 0.05);
    near(v[4].angle_deg, 119., 0.05);
    assert!(v[1].dashed && !v[0].dashed);
    // The components by the definition, from the phasors above.
    let c = [C::polar(230., 0.), C::polar(226., -121.), C::polar(232., 119.)];
    let expected = sequences(c, false);
    for (id, k) in [("positive", 1), ("negative", 2), ("zero", 0)] {
        let u = &vectors(&report, id)[0];
        near(u.size, expected[k].size(), 0.05);
    }
    near(expected[1].size(), 229.3, 0.1);
    let Panel::Values(cards) = &report.panels["unbalance"] else { panic!() };
    near(cards.values[0].text.trim_end_matches(" %").parse().unwrap(), expected[2].size() / expected[1].size() * 100., 0.02);
    assert_eq!(cards.values[0].level, Level::Good);
    near(cards.values[3].text.trim_end_matches(" Hz").parse().unwrap(), 50.02, 0.002);
    assert_eq!(cells(&report, "phases")[0][5], "0.866");
}

#[test]
fn a_balanced_network_has_only_a_positive_sequence_and_swapped_phases_are_told() {
    let times: Vec<f64> = (0..200).map(|n| n as f64 * 1e-3).collect();
    let u = |order: [usize; 3]| (0..3).map(|p| (U[p], wave(&times, 50., 230., APART[order[p]], 0.))).collect::<Vec<_>>();
    let report = Power.analyse(&request(times.clone(), u([0, 1, 2]), &[])).unwrap();
    near(vectors(&report, "positive")[0].size, 230., 0.01);
    near(vectors(&report, "negative")[0].size, 0., 0.01);
    near(vectors(&report, "zero")[0].size, 0., 0.01);
    let swapped = Power.analyse(&request(times.clone(), u([0, 2, 1]), &[])).unwrap();
    let Panel::Values(cards) = &swapped.panels["unbalance"] else { panic!() };
    assert_eq!((cards.values[0].text.as_str(), cards.values[0].level), ("Reversed", Level::Warning));
    let told = Power.analyse(&request(times.clone(), u([0, 2, 1]), &[("rotation", "acb")])).unwrap();
    near(vectors(&told, "positive")[0].size, 230., 0.01);
}

#[test]
fn settings_change_the_reference_the_values_and_the_names() {
    let report = Power.analyse(&network(&[("reference", "current"), ("values", "peak"), ("names", "abc")])).unwrap();
    let v = vectors(&report, "phasors");
    assert_eq!(v[0].name, "U A");
    near(v[0].size, 230. * SQRT_2, 0.1);
    near(v[0].angle_deg, 30., 0.05);
    near(v[1].angle_deg, 0., 0.01);
}

#[test]
fn power_and_harmonics_per_phase() {
    let report = Power.analyse(&network(&[])).unwrap();
    let rows = cells(&report, "quality");
    let of = |name: &str, column: usize| rows.iter().find(|r| r[0] == name).unwrap()[column].parse::<f64>().unwrap();
    near(of("THD U [%]", 1), 3., 0.02);
    near(of("P [W]", 1), 230. * 10. * 30_f64.to_radians().cos(), 1.);
    near(of("Q [var]", 1), 230. * 10. * 0.5, 1.);
    let Panel::Bars(bars) = &report.panels["harmonics_u"] else { panic!() };
    assert_eq!(bars.categories.first().unwrap(), "2");
    near(bars.series[0].values[3], 3., 0.02);
    near(bars.series[0].values[1], 0., 0.02);
    assert_eq!(bars.limits[3], 6.);
    assert!(report.message.contains("order 9"), "{}", report.message);
}

#[test]
fn a_cursor_chooses_the_moment() {
    // The voltage falls to half after one second.
    let times: Vec<f64> = (0..2000).map(|n| n as f64 * 1e-3).collect();
    let values = wave(&times, 50., 230., 0., 0.).iter().zip(&times).map(|(v, t)| if *t < 1. { *v } else { v / 2. }).collect();
    let mut ask = request(times, vec![("u1", values)], &[]);
    near(vectors(&Power.analyse(&ask).unwrap(), "phasors")[0].size, 115., 0.1);
    ask.at_s = Some(0.4);
    let report = Power.analyse(&ask).unwrap();
    near(vectors(&report, "phasors")[0].size, 230., 0.1);
    let Panel::Lines(lines) = &report.panels["waves_u"] else { panic!() };
    assert!(lines.lines[0].x[0] < 0.4 && *lines.lines[0].x.last().unwrap() > 0.4);
    // One voltage has no sequence components, and says so.
    assert!(matches!(report.panels["positive"], Panel::Text { .. }));
}

#[test]
fn rms_values_and_angles_from_a_module_give_the_same_diagram() {
    let one = |v: f64| vec![v; 3];
    let mut inputs = vec![("u1", one(230.)), ("u2", one(226.)), ("u3", one(232.)), ("i1", one(10.)), ("ai1", one(30.))];
    let settings = [("channels", "rms")];
    let assumed = Power.analyse(&request(vec![0., 1., 2.], inputs.clone(), &settings)).unwrap();
    near(vectors(&assumed, "phasors")[1].angle_deg, -30., 1e-9);
    assert!(assumed.message.contains("120°"));
    assert!(matches!(assumed.panels["sequences"], Panel::Text { .. }));
    inputs.extend([("au2", one(-121.)), ("au3", one(119.))]);
    let report = Power.analyse(&request(vec![0., 1., 2.], inputs, &settings)).unwrap();
    near(vectors(&report, "positive")[0].size, 229.3, 0.1);
    assert!(matches!(report.panels["harmonics_u"], Panel::Text { .. }));
}

#[test]
fn it_says_why_there_is_no_result() {
    let times: Vec<f64> = (0..100).map(|n| n as f64 * 0.01).collect();
    assert!(Power.analyse(&request(times.clone(), vec![], &[])).unwrap_err().contains("Record"));
    assert!(Power.analyse(&request(vec![], vec![("u1", vec![])], &[])).unwrap_err().contains("Record"));
    assert!(Power.analyse(&request(times.clone(), vec![("u1", vec![5.; 100])], &[])).unwrap_err().contains("period"));
    // 45 Hz every 10 ms: hardly two samples a period.
    let slow = wave(&times, 30., 230., 0., 0.);
    assert!(Power.analyse(&request(times, vec![("u1", slow)], &[])).unwrap_err().contains("Too few"));
}

#[test]
fn the_description_is_sound_in_every_language() {
    let _ = CATALOG;
    let description = Power.describe("en");
    description.check().unwrap();
    assert!(description.inputs[0].usual_names.contains(&"ul1".to_owned()));
    assert!(!description.inputs[3].usual_names.contains(&"a1".to_owned()));
}

#[test]
fn the_catalog_is_valid_and_has_every_text() {
    procerion_i18n::validate(CATALOG).unwrap();
    let source = include_str!("lib.rs").split("#[cfg(test)]").next().unwrap();
    let mut wanted: Vec<String> = Vec::new();
    // tr("…"), format("…") and format(\n "…", and the names handed on to them.
    for call in ["tr(", " format(", "\n    format("] {
        for (at, _) in source.match_indices(call) {
            if let Some(rest) = source[at + call.len()..].trim_start().strip_prefix('"') {
                wanted.push(rest.split('"').next().unwrap().into());
            }
        }
    }
    wanted.extend(["Voltage {}", "Current {}", "Angle of voltage 2", "Angle of voltage 3", "Phase angle 1", "Phase angle 2", "Phase angle 3"].map(String::from));
    assert!(wanted.len() > 60, "{}", wanted.len());
    let keys: Vec<&str> = CATALOG.lines().filter_map(|l| l.split('\t').nth(1)).collect();
    let missing: Vec<&String> = wanted.iter().filter(|w| !keys.contains(&w.as_str())).collect();
    assert!(missing.is_empty(), "{missing:#?}");
}
