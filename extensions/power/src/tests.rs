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
        times_s: times,
        inputs: inputs.into_iter().map(|(id, values)| (id.to_owned(), Samples { name: id.into(), values, ..Default::default() })).collect(),
        ..Default::default()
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
    let report = Power::default().analyse(&network(&[])).unwrap();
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
    let report = Power::default().analyse(&request(times.clone(), u([0, 1, 2]), &[])).unwrap();
    near(vectors(&report, "positive")[0].size, 230., 0.01);
    near(vectors(&report, "negative")[0].size, 0., 0.01);
    near(vectors(&report, "zero")[0].size, 0., 0.01);
    let swapped = Power::default().analyse(&request(times.clone(), u([0, 2, 1]), &[])).unwrap();
    let Panel::Values(cards) = &swapped.panels["unbalance"] else { panic!() };
    assert_eq!((cards.values[0].text.as_str(), cards.values[0].level), ("Reversed", Level::Warning));
    let told = Power::default().analyse(&request(times.clone(), u([0, 2, 1]), &[("rotation", "acb")])).unwrap();
    near(vectors(&told, "positive")[0].size, 230., 0.01);
}

#[test]
fn settings_change_the_reference_the_values_and_the_names() {
    let report = Power::default().analyse(&network(&[("reference", "current"), ("values", "peak"), ("names", "abc")])).unwrap();
    let v = vectors(&report, "phasors");
    assert_eq!(v[0].name, "U A");
    near(v[0].size, 230. * SQRT_2, 0.1);
    near(v[0].angle_deg, 30., 0.05);
    near(v[1].angle_deg, 0., 0.01);
}

#[test]
fn power_and_harmonics_per_phase() {
    let report = Power::default().analyse(&network(&[])).unwrap();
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
    near(vectors(&Power::default().analyse(&ask).unwrap(), "phasors")[0].size, 115., 0.1);
    ask.at_s = Some(0.4);
    let report = Power::default().analyse(&ask).unwrap();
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
    let assumed = Power::default().analyse(&request(vec![0., 1., 2.], inputs.clone(), &settings)).unwrap();
    near(vectors(&assumed, "phasors")[1].angle_deg, -30., 1e-9);
    assert!(assumed.message.contains("120°"));
    assert!(matches!(assumed.panels["sequences"], Panel::Text { .. }));
    inputs.extend([("au2", one(-121.)), ("au3", one(119.))]);
    let report = Power::default().analyse(&request(vec![0., 1., 2.], inputs, &settings)).unwrap();
    near(vectors(&report, "positive")[0].size, 229.3, 0.1);
    assert!(matches!(report.panels["harmonics_u"], Panel::Text { .. }));
}

#[test]
fn it_says_why_there_is_no_result() {
    let times: Vec<f64> = (0..100).map(|n| n as f64 * 0.01).collect();
    assert!(Power::default().analyse(&request(times.clone(), vec![], &[])).unwrap_err().contains("Record"));
    assert!(Power::default().analyse(&request(vec![], vec![("u1", vec![])], &[])).unwrap_err().contains("Record"));
    assert!(Power::default().analyse(&request(times.clone(), vec![("u1", vec![5.; 100])], &[])).unwrap_err().contains("period"));
    // 45 Hz every 10 ms: hardly two samples a period.
    let slow = wave(&times, 30., 230., 0., 0.);
    assert!(Power::default().analyse(&request(times, vec![("u1", slow)], &[])).unwrap_err().contains("Too few"));
}

#[test]
fn the_description_is_sound_in_every_language() {
    let _ = CATALOG;
    let description = Power::default().describe("en");
    description.check().unwrap();
    assert!(description.inputs[0].usual_names.contains(&"ul1".to_owned()));
    assert!(!description.inputs[3].usual_names.contains(&"a1".to_owned()));
}

#[test]
fn the_catalog_is_valid_and_has_every_text() {
    procerion_i18n::validate(CATALOG).unwrap();
    let files = [include_str!("lib.rs"), include_str!("over_time.rs"), include_str!("energy.rs")];
    let source: String = files.iter().map(|f| f.split("#[cfg(test)]").next().unwrap()).collect();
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

/// The network of `network` with currents that add up to 0, and its voltages between phases.
fn without_neutral(settings: &[(&str, &str)]) -> (Analyse, Analyse) {
    let times: Vec<f64> = (0..1000).map(|n| n as f64 * 1e-3).collect();
    let (u, i) = ([(230., 0.), (226., -121.), (232., 119.)], [(10., -30.), (6., -170.)]);
    let u = u.map(|(v, a)| wave(&times, 50., v, a, 3.));
    let i = i.map(|(v, a)| wave(&times, 50., v, a, 8.));
    let add = |a: &[f64], b: &[f64], k: f64, by: f64| a.iter().zip(b).map(|(a, b)| (a + k * b) * by).collect::<Vec<f64>>();
    let i = [i[0].clone(), i[1].clone(), add(&i[0], &i[1], 1., -1.)];
    let mut star: Vec<(&str, Vec<f64>)> = (0..3).flat_map(|p| [(U[p], u[p].clone()), (I[p], i[p].clone())]).collect();
    star.sort_by_key(|c| c.0);
    // Two voltages and two currents are enough.
    let lines = vec![(U[0], add(&u[0], &u[1], -1., 1.)), (U[1], add(&u[1], &u[2], -1., 1.)), (I[0], i[0].clone()), (I[1], i[1].clone())];
    let with = |inputs, more: &[(&str, &str)]| {
        let mut ask = request(times.clone(), inputs, &[settings, more].concat());
        ask.fresh = Some(plc_runtime_client::analysis::Fresh { restart: true, times_s: ask.times_s.clone(), inputs: ask.inputs.clone() });
        ask
    };
    (with(star, &[]), with(lines, &[("network", "lines")]))
}

#[test]
fn without_neutral_two_voltages_and_two_currents_give_the_same_power_and_energy() {
    let (star, lines) = without_neutral(&[("loops", "between")]);
    let (star, lines) = (Power::default().analyse(&star).unwrap(), Power::default().analyse(&lines).unwrap());
    lines.check().unwrap();
    // The three phases together are the same; a phase alone depends on where its voltage is taken to.
    let sums = |r: &Report| cells(r, "power_phases")[3][3..].to_vec();
    assert_eq!(sums(&star), sums(&lines));
    let all = |r: &Report, name: &str| cells(r, "quality").iter().find(|c| c[0] == name).unwrap()[4].clone();
    assert_eq!((all(&star, "P [W]"), all(&star, "Q [var]")), (all(&lines, "P [W]"), all(&lines, "Q [var]")));
    let energy = |r: &Report| match &r.panels["energy_total"] {
        Panel::Values(v) => v.values[0].text.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(energy(&star), energy(&lines));
    assert_eq!(cells(&star, "impedance"), cells(&lines, "impedance"));
    // The voltages are shown as measured, the third from the two others.
    let v = vectors(&lines, "phasors");
    assert_eq!((v[0].name.as_str(), v[4].name.as_str()), ("U L1-L2", "U L3-L1"));
    near(v[0].size, C::polar(230., 0.).plus(C::polar(-226., -121.)).size(), 0.05);
    near(v[0].angle_deg, 0., 1e-6);
    assert_eq!(cells(&lines, "phases").len(), 6);
    // The unbalance is the same; a zero sequence cannot be seen.
    let card = |r: &Report, n: usize| match &r.panels["unbalance"] {
        Panel::Values(v) => v.values[n].text.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(card(&star, 0), card(&lines, 0));
    assert_eq!(card(&lines, 1), "–");
    assert!(matches!(lines.panels["zero"], Panel::Text { .. }));
}

#[test]
fn without_neutral_too_little_gives_no_power_and_the_wrong_choice_is_told() {
    let (_, mut ask) = without_neutral(&[]);
    ask.inputs.remove("i2");
    ask.fresh.as_mut().unwrap().inputs.remove("i2");
    let report = Power::default().analyse(&ask).unwrap();
    for id in ["power_trend", "energy_total"] {
        assert!(matches!(report.panels[id], Panel::Text { .. }), "{id}");
    }
    for (name, told) in [("GRID.UL1L2", true), ("GRID.U_12", true), ("GRID.UL1", false), ("GRID.U1", false)] {
        let mut ask = network(&[]);
        ask.inputs.get_mut("u1").unwrap().name = name.into();
        assert_eq!(Power::default().analyse(&ask).unwrap().message.contains("Without neutral"), told, "{name}");
    }
}

#[test]
fn a_module_without_neutral_gives_power_from_the_voltages_between_phases() {
    // 230 V between the phases and 10 A, 30 degrees behind: sqrt(3) U I cos(30).
    let one = |v: f64| vec![v; 4];
    let mut inputs = vec![("u1", one(230.)), ("u2", one(230.)), ("u3", one(230.))];
    for p in 0..3 {
        inputs.extend([(I[p], one(10.)), (["ai1", "ai2", "ai3"][p], one(30.))]);
    }
    let mut ask = request(vec![0., 1., 2., 3.], inputs, &[("channels", "rms"), ("network", "lines")]);
    ask.fresh = Some(plc_runtime_client::analysis::Fresh { restart: true, times_s: ask.times_s.clone(), inputs: ask.inputs.clone() });
    let report = Power::default().analyse(&ask).unwrap();
    let sum = &cells(&report, "power_phases")[3];
    assert_eq!((sum[3].as_str(), sum[4].as_str(), sum[6].as_str()), ("3.45", "1.99", "0.866"));
    let v = vectors(&report, "phasors");
    near(v[1].angle_deg, -60., 1e-6);
    let Panel::Values(cards) = &report.panels["energy_total"] else { panic!() };
    assert_eq!(cards.values[0].text, "2.875 Wh");
}

/// 230 V feeding 20 + j5 ohm, then 2.5 + j1.8 ohm from one second on.
fn fault(settings: &[(&str, &str)]) -> Analyse {
    let times: Vec<f64> = (0..2000).map(|n| n as f64 * 1e-3).collect();
    let mut inputs = Vec::new();
    for p in 0..3 {
        inputs.push((U[p], wave(&times, 50., 230., APART[p], 0.)));
        let through = |z: C| wave(&times, 50., 230. / z.size(), APART[p] - z.degrees(), 0.);
        let (before, after) = (through(C { re: 20., im: 5. }), through(C { re: 2.5, im: 1.8 }));
        inputs.push((I[p], (0..2000).map(|n| if n < 1000 { before[n] } else { after[n] }).collect()));
    }
    request(times, inputs, settings)
}

fn plane(report: &Report, id: &str) -> plc_runtime_client::analysis::Plane {
    match &report.panels[id] {
        Panel::Plane(p) => p.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_impedance_goes_from_the_load_to_the_fault_and_into_a_zone() {
    let mut ask = fault(&[("zones", "show")]);
    let report = Power::default().analyse(&ask).unwrap();
    report.check().unwrap();
    let row = &cells(&report, "impedance")[1];
    assert_eq!((row[0].as_str(), row[1].as_str(), row[2].as_str(), row[6].as_str()), ("Z L2", "2.50", "1.80", "1"));
    let shown = plane(&report, "impedance_plane");
    let path = &shown.paths[0];
    near(path.x[0], 20., 0.01);
    near(path.y[0], 5., 0.01);
    near(*path.x.last().unwrap(), 2.5, 0.01);
    assert_eq!(path.times_s.len(), path.x.len());
    assert_eq!((shown.areas.len(), shown.range), (2, None));
    let Panel::Lines(size) = &report.panels["z_size"] else { panic!() };
    near(size.lines[0].y[0], 20_f64.hypot(5.), 0.01);
    ask.at_s = Some(0.4);
    let before = Power::default().analyse(&ask).unwrap();
    assert_eq!(cells(&before, "impedance")[0][6], "–");
    // Between the phases the same impedance is seen in a balanced network.
    let between = Power::default().analyse(&fault(&[("loops", "between")])).unwrap();
    let row = &cells(&between, "impedance")[2];
    assert_eq!((row[0].as_str(), row[1].as_str(), row[2].as_str()), ("Z L3-L1", "2.50", "1.80"));
    // Small zones are not made a dot by the load.
    let small = Power::default().analyse(&fault(&[("zones", "show"), ("reach1", "1"), ("reach2", "2"), ("resistance", "1")])).unwrap();
    assert!(plane(&small, "impedance_plane").range.unwrap()[1] < 6.);
    // Counted the other way it points behind.
    let turned = Power::default().analyse(&fault(&[("direction", "source")])).unwrap();
    assert_eq!(cells(&turned, "impedance")[0][1], "-2.50");
}

#[test]
fn power_over_time_the_triangle_and_the_phases_agree() {
    let report = Power::default().analyse(&network(&[])).unwrap();
    report.check().unwrap();
    // The fundamental, 30 degrees behind.
    let expected = (230. * 10. + 226. * 10.02 * (31_f64 - 30.).to_radians().cos()) / 1000.;
    let rows = cells(&report, "power_phases");
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0][3], "1.99");
    assert_eq!(rows[0][4], "1.15");
    let Panel::Lines(trend) = &report.panels["power_trend"] else { panic!() };
    let mean = |n: usize| trend.lines[n].y.iter().sum::<f64>() / trend.lines[n].y.len() as f64;
    let (s, p, q) = (mean(0), mean(1), mean(2));
    near(s, p.hypot(q), 1e-3);
    near(p, rows[3][3].parse().unwrap(), 0.01);
    assert!(s > expected, "all three phases");
    let triangle = plane(&report, "triangle");
    assert!(triangle.bare && triangle.paths[2].label.starts_with("S = 6.8"), "{:?}", triangle.paths[2]);
    let Panel::Lines(voltage) = &report.panels["voltage_trend"] else { panic!() };
    assert!(voltage.lines[3].right && voltage.right.is_some());
    // A module's values give the same, but nothing without the angle.
    let one = |v: f64| vec![v; 3];
    let mut inputs = vec![("u1", one(230.)), ("i1", one(10.)), ("ai1", one(30.))];
    let module = Power::default().analyse(&request(vec![0., 1., 2.], inputs.clone(), &[("channels", "rms")])).unwrap();
    assert_eq!(cells(&module, "power_phases")[0][3], "1.99");
    assert_eq!(cells(&module, "impedance")[0][3], "23.00");
    inputs.pop();
    let blind = Power::default().analyse(&request(vec![0., 1., 2.], inputs, &[("channels", "rms")])).unwrap();
    assert!(matches!(blind.panels["power_trend"], Panel::Text { .. }) && matches!(blind.panels["impedance"], Panel::Text { .. }));
}

#[test]
fn energy_follows_the_recording_and_not_the_view() {
    let mut power = Power::default();
    let mut ask = fault(&[]);
    ask.fresh = Some(plc_runtime_client::analysis::Fresh { restart: true, times_s: ask.times_s.clone(), inputs: ask.inputs.clone() });
    let cards = |report: &Report| match &report.panels["energy_total"] {
        Panel::Values(v) => v.clone(),
        other => panic!("{other:?}"),
    };
    // 7.468 kW for one second, then 41.79 kW for 0.8 s; the last block is still open.
    let report = power.analyse(&ask).unwrap();
    near(cards(&report).values[0].text.trim_end_matches(" Wh").parse().unwrap(), (7468. + 41790. * 0.8) / 3600., 0.05);
    // The same view again counts nothing, and a view without a period leaves the count.
    ask.fresh = None;
    assert_eq!(cards(&power.analyse(&ask).unwrap()), cards(&report));
    let blank = power.analyse(&request(vec![0., 1.], vec![("u1", vec![0., 0.])], &[])).unwrap();
    assert!(!blank.message.is_empty() && cards(&blank) == cards(&report));
    ask.action = Some(cards(&report).actions[0].id.clone());
    assert!(matches!(power.analyse(&ask).unwrap().panels["energy_total"], Panel::Text { .. }));
}
