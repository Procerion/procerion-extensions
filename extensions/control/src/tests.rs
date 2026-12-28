use super::*;
use plc_runtime_client::analysis::Samples;

fn near(value: f64, wanted: f64, by: f64) {
    assert!((value - wanted).abs() <= by, "{value} is not {wanted}");
}

/// A loop as a dead time and a first order: the answers are known on paper.
fn first_order(t: f64, dead: f64, time: f64) -> f64 {
    if t <= dead {
        0.
    } else {
        1. - (-(t - dead) / time).exp()
    }
}

/// A damped second order from rest: 16.3 % overshoot at a damping of 0.5.
fn second_order(t: f64, damping: f64, frequency: f64) -> f64 {
    let root = (1. - damping * damping).sqrt();
    1. - (-damping * frequency * t).exp() * ((frequency * root * t).cos() + damping / root * (frequency * root * t).sin())
}

/// Small numbers that are not in step with anything.
fn noise(n: usize) -> f64 {
    ((n as f64 * 12.9898).sin() * 43758.5453).fract() - 0.5
}

/// Steps at `at` seconds to `to`, from 18, each answered by `of` (seconds after it, 0..1).
fn recording(steps: &[(f64, f64)], until: f64, of: &dyn Fn(usize, f64) -> f64) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
    let times: Vec<f64> = (0..(until * 10.) as usize).map(|n| n as f64 / 10.).collect();
    let mut sp = Vec::new();
    let mut pv = Vec::new();
    for &t in &times {
        let k = steps.iter().rposition(|s| t >= s.0 - 1e-9);
        let from = |k: usize| if k == 0 { 18. } else { steps[k - 1].1 };
        sp.push(k.map_or(18., |k| steps[k].1));
        pv.push(k.map_or(18., |k| from(k) + (steps[k].1 - from(k)) * of(k, t - steps[k].0)));
    }
    (times, sp, pv)
}

fn request(times: Vec<f64>, inputs: Vec<(&str, Vec<f64>)>, settings: &[(&str, &str)]) -> Analyse {
    Analyse {
        id: 1,
        language: "en".into(),
        settings: settings.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect(),
        times_s: times,
        inputs: inputs.into_iter().map(|(id, values)| (id.to_owned(), Samples { name: format!("MAIN.{id}"), values, ..Default::default() })).collect(),
        ..Default::default()
    }
}

fn cells(report: &Report, id: &str) -> Vec<Vec<String>> {
    match &report.panels[id] {
        Panel::Table(t) => t.rows.iter().map(|r| r.cells.clone()).collect(),
        other => panic!("{id}: {other:?}"),
    }
}

fn cell(report: &Report, id: &str, row: &str, column: usize) -> String {
    cells(report, id).into_iter().find(|c| c[0].starts_with(row)).unwrap_or_else(|| panic!("no {row} in {id}"))[column].clone()
}

#[test]
fn a_first_order_answer_has_the_times_of_the_textbook() {
    let (times, sp, pv) = recording(&[(10., 22.)], 120., &|_, t| first_order(t, 4., 10.));
    let found = steps(&times, &sp, &pv, step::least_step(&sp, &pv));
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].t0, found[0].from, found[0].to, found[0].ramp_s), (10., 18., 22., 0.));
    let a = answer(&times, &sp, &pv, &found[0], 0.2);
    near(a.dead_s.unwrap(), 4. + 10. * (1_f64 / 0.98).ln(), 0.01);
    near(a.rise_s.unwrap(), 10. * 9_f64.ln(), 0.01);
    // 5 % of the step is left after three time constants.
    near(a.settling_s.unwrap(), 4. + 10. * 20_f64.ln(), 0.11);
    assert_eq!((a.overshoot, a.peak), (0., None));
    let error: Vec<f64> = sp.iter().zip(&pv).map(|(s, p)| s - p).collect();
    // The area is the step times the dead time and the time constant.
    near(absolute_error(&times, &error, 10., 100.), 4. * 14., 0.25);
    near(absolute_error(&times, &error, 10., 2.05), 4. * 2.05, 1e-6);
}

#[test]
fn a_damped_answer_has_its_overshoot_and_peak_both_ways() {
    for to in [22., 14.] {
        let (times, sp, pv) = recording(&[(10., to)], 120., &|_, t| second_order(t, 0.5, 0.4));
        let found = steps(&times, &sp, &pv, 0.1);
        let a = answer(&times, &sp, &pv, &found[0], 0.2);
        near(a.overshoot, 16.30, 0.02);
        let (at, value) = a.peak.unwrap();
        near(at, std::f64::consts::PI / (0.4 * 0.75_f64.sqrt()), 0.06);
        near(value, 18. + (to - 18.) * 1.163, 0.001);
        assert!(a.settling_s.unwrap() > at && a.last_error.abs() < 1e-3);
    }
}

#[test]
fn what_has_not_happened_is_not_told() {
    // A loop without integral stays 20 % short.
    let (times, sp, pv) = recording(&[(10., 22.)], 120., &|_, t| 0.8 * first_order(t, 0., 10.));
    let a = answer(&times, &sp, &pv, &steps(&times, &sp, &pv, 0.1)[0], 0.2);
    assert_eq!((a.rise_s, a.settling_s), (None, None));
    near(a.last_error, 0.8, 0.01);
    // On its way through the tolerance as the recording ends.
    let (times, sp, pv) = recording(&[(10., 22.)], 14.6, &|_, t| t / 4.5);
    let a = answer(&times, &sp, &pv, &steps(&times, &sp, &pv, 0.1)[0], 0.2);
    assert!((pv[pv.len() - 1] - 22.).abs() < 0.2 && a.settling_s.is_none(), "{a:?}");
}

#[test]
fn noise_is_neither_movement_nor_overshoot() {
    let (times, sp, mut pv) = recording(&[(10., 22.)], 120., &|_, t| first_order(t, 4., 10.));
    pv.iter_mut().enumerate().for_each(|(n, v)| *v += 0.08 * noise(n));
    let found = steps(&times, &sp, &pv, step::least_step(&sp, &pv));
    let a = answer(&times, &sp, &pv, &found[0], 0.2);
    assert!((4. ..5.).contains(&a.dead_s.unwrap()), "{a:?}");
    near(a.rise_s.unwrap(), 21.97, 0.6);
    assert_eq!(a.overshoot, 0.);
    let error: Vec<f64> = sp.iter().zip(&pv).map(|(s, p)| s - p).collect();
    assert_eq!(oscillation(&times[100..], &error[100..], 0.1, true), None);
}

#[test]
fn a_ramp_is_told_and_a_gliding_setpoint_is_no_step() {
    let times: Vec<f64> = (0..1000).map(|n| n as f64 / 10.).collect();
    let ramp: Vec<f64> = times.iter().map(|t| 18. + 4. * ((t - 10.) / 5.).clamp(0., 1.)).collect();
    let found = steps(&times, &ramp, &ramp, 0.1);
    assert_eq!(found.len(), 1);
    near(found[0].ramp_s, 4.9, 0.11);
    let glide: Vec<f64> = times.iter().map(|t| 40. - t / 10.).collect();
    assert!(steps(&times, &glide, &glide, 0.1).is_empty());
    // Small touches of the setpoint are left out when a least step is given.
    let touches: Vec<f64> = times.iter().map(|t| if *t > 50. { 18.2 } else { 18. }).collect();
    assert_eq!(steps(&times, &touches, &touches, 0.1).len(), 1);
    assert!(steps(&times, &touches, &touches, 0.5).is_empty());
}

#[test]
fn an_oscillation_is_told_with_its_period_and_whether_it_dies() {
    let times: Vec<f64> = (0..2000).map(|n| n as f64 / 10.).collect();
    let swing = |decay: f64| times.iter().map(|t| 0.3 + 1.5 * (-t * decay).exp() * (std::f64::consts::TAU * t / 25.).sin()).collect::<Vec<f64>>();
    let goes = oscillation(&times, &swing(0.), 0.2, false).unwrap();
    near(goes.period_s, 25., 0.3);
    near(goes.amplitude, 1.5, 0.02);
    assert!(!goes.decays);
    assert!(oscillation(&times, &swing(0.01), 0.2, false).unwrap().decays);
    assert_eq!(oscillation(&times, &swing(0.), 2., false), None, "smaller than what counts");
}

#[test]
fn the_loops_quality_counts_time_and_not_samples() {
    // Half the time 1 off, sampled ten times as often while it is right, and a hole.
    let mut times: Vec<f64> = (0..100).map(|n| n as f64).collect();
    times.extend((1000..2000).map(|n| 900. + n as f64 / 10.));
    let sp = vec![20.; times.len()];
    let pv: Vec<f64> = times.iter().map(|t| if *t < 100. { 19. } else { 20. }).collect();
    let k = step::kept(&times, &sp, &pv, 0.5).unwrap();
    // The usual gap is 0.1 s, so the slow part is a hole each second.
    near(k.seconds, 99.9, 0.01);
    let even: Vec<f64> = (0..200).map(|n| n as f64).collect();
    let (sp, pv) = (vec![20.; 200], even.iter().map(|t| if *t < 100. { 19. } else { 20. }).collect::<Vec<f64>>());
    let k = step::kept(&even, &sp, &pv, 0.5).unwrap();
    near(k.inside, 100. * 99. / 199., 1e-9);
    near(k.mean_error, 100. / 199., 1e-9);
    assert_eq!(k.largest_error, 1.);
    // A saw between 20 and 100 %, with noise too small to be a turn.
    let out: Vec<f64> = even.iter().map(|t| (20. + ((t % 40.) - 20.).abs() * 4. + 0.2 * noise(*t as usize)).min(100.)).collect();
    let w = step::work(&even, &out, 0., 100.).unwrap();
    assert_eq!(w.turns, 9);
    near(w.travel, 80. * 10. - 4., 25.);
    assert!((1.0..6.).contains(&w.at_limit), "{w:?}");
}

#[test]
fn a_short_peak_survives_thinning() {
    let x: Vec<f64> = (0..100_000).map(|n| n as f64).collect();
    let mut y = vec![0.; 100_000];
    y[54_321] = 9.;
    let (tx, ty) = thinned(&x, &y, 3000);
    assert!(tx.len() <= 3002 && tx.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(ty.iter().copied().fold(0., f64::max), 9.);
    assert_eq!(tx.last(), Some(&99_999.));
}

/// Up, down and up again: slow, slow, and faster with some overshoot.
fn tuned() -> Analyse {
    let (times, sp, pv) = recording(&[(10., 22.), (130., 18.), (250., 22.)], 370., &|k, t| if k < 2 { first_order(t, 4., 20.) } else { second_order(t, 0.5, 0.2) });
    let kp: Vec<f64> = times.iter().map(|t| if *t < 250. { 1.5 } else { 2.5 }).collect();
    let out = pv.iter().map(|v| (v - 18.) * 20.).collect();
    request(times, vec![("sp", sp), ("pv", pv), ("kp", kp), ("out", out)], &[("unit", "°C")])
}

#[test]
fn one_tuning_stands_beside_another() {
    let mut control = Loop::default();
    let report = control.analyse(&tuned()).unwrap();
    report.check().unwrap();
    // The newest step, and the one before the same way: not the step down between them.
    assert_eq!(cell(&report, "results", "Step", 1), "18.00 °C → 22.00 °C");
    assert_eq!(cell(&report, "compare", "Rise", 1), "43.9 s");
    assert_eq!(cells(&report, "compare")[1][3], "-81 %");
    assert_eq!(cell(&report, "compare", "Overshoot", 1), "0.00 %");
    assert!(cell(&report, "compare", "Overshoot", 2).starts_with("16.3"));
    assert_eq!((cell(&report, "compare", "Gain", 1), cell(&report, "compare", "Gain", 2)), ("1.50".into(), "2.50".into()));
    assert!(cell(&report, "compare", "IAE per unit over 120 s", 1).starts_with("24.0") || cell(&report, "compare", "IAE per unit over 120 s", 1).starts_with("23.9"));
    assert_eq!(cells(&report, "steps").len(), 3);
    assert!(report.message.contains("Step 3 of 3"));
    // Its flags stand on the scope's own time axis.
    let Panel::Lines(l) = &report.panels["response"] else { panic!() };
    let peak = l.flags.iter().find(|f| f.text.starts_with("Peak")).unwrap();
    near(peak.x, 250. + std::f64::consts::PI / (0.2 * 0.75_f64.sqrt()), 0.1);
    assert!(l.lines[0].x[0] < 250. && l.lines[0].x[0] > 230.);
    // Cursor A in the second step.
    let mut ask = tuned();
    ask.at_s = Some(200.);
    let report = control.analyse(&ask).unwrap();
    assert_eq!(cell(&report, "results", "Step", 1), "22.00 °C → 18.00 °C");
    assert_eq!(cell(&report, "results", "Overshoot", 1), "0.00 %");
}

#[test]
fn an_integral_time_of_type_time_is_told_in_seconds() {
    let mut control = Loop::default();
    let mut ask = tuned();
    let ti = ask.times_s.iter().map(|t| if *t < 200. { 40e9 } else { 20e9 }).collect();
    ask.inputs.insert("ti".into(), Samples { name: "MAIN.Ti".into(), kind: "TIME".into(), values: ti });
    let report = control.analyse(&ask).unwrap();
    let compared = cells(&report, "compare");
    assert_eq!(compared.last().unwrap()[1..], ["40.0 s", "20.0 s", "-50 %"]);
    assert_eq!(cell(&report, "results", "Integral time", 1), "20.0 s");
}

#[test]
fn a_step_kept_is_compared_with_until_it_is_forgotten() {
    let mut control = Loop::default();
    let mut ask = tuned();
    ask.at_s = Some(20.);
    ask.action = Some(KEEP.into());
    control.analyse(&ask).unwrap();
    // Another recording, with one step: it stands beside the one kept.
    let (times, sp, pv) = recording(&[(5., 28.)], 100., &|_, t| first_order(t, 4., 10.));
    let other = request(times, vec![("sp", sp), ("pv", pv)], &[]);
    let report = control.analyse(&other).unwrap();
    assert_eq!(cells(&report, "compare")[1][1..], ["43.9 s", "22.0 s", "-50 %"]);
    let mut forget = other.clone();
    forget.action = Some(FORGET.into());
    let report = control.analyse(&forget).unwrap();
    assert!(matches!(report.panels["compare"], Panel::Text { .. }));
}

#[test]
fn a_loop_at_rest_has_its_quality_without_a_step() {
    let times: Vec<f64> = (0..3600).map(|n| n as f64).collect();
    let pv: Vec<f64> = times.iter().map(|t| 21. + 0.8 * (std::f64::consts::TAU * t / 300.).sin()).collect();
    let out: Vec<f64> = times.iter().map(|t| 50. + 30. * (std::f64::consts::TAU * t / 300.).cos()).collect();
    let mut ask = request(times, vec![("sp", vec![21.; 3600]), ("pv", pv), ("out", out)], &[("tolerance", "0.4")]);
    let report = Loop::default().analyse(&ask).unwrap();
    report.check().unwrap();
    assert!(report.message.contains("No step"));
    assert!(matches!(report.panels["figures"], Panel::Text { .. }));
    assert_eq!(cell(&report, "kept", "Oscillation", 1), "Goes on: ±0.800 every 300 s");
    // A sine is within half its height a third of the time.
    let inside: f64 = cell(&report, "kept", "Within ±0.4", 1).trim_end_matches(" %").parse().unwrap();
    near(inside, 33.3, 0.5);
    let turns: f64 = cell(&report, "kept", "Output, turns", 1).parse().unwrap();
    near(turns, 24., 1.1);
    let Panel::Chart(c) = &report.panels["valve"] else { panic!() };
    assert_eq!((c.curves[0].x.len(), c.marks.len()), (1800, 1));
    ask.inputs.remove("out");
    assert!(matches!(Loop::default().analyse(&ask).unwrap().panels["valve"], Panel::Text { .. }));
    ask.inputs.remove("pv");
    assert!(Loop::default().analyse(&ask).unwrap_err().contains("measurement"));
}

#[test]
fn missing_samples_break_nothing() {
    let mut ask = tuned();
    for (id, from) in [("sp", 300), ("pv", 1290), ("out", 0)] {
        ask.inputs.get_mut(id).unwrap().values[from..from + 40].fill(f64::NAN);
    }
    let report = Loop::default().analyse(&ask).unwrap();
    report.check().unwrap();
    assert_eq!(cells(&report, "steps").len(), 3);
    serde_json_round(&report);
    // Nothing at all but holes.
    ask.inputs.get_mut("pv").unwrap().values.fill(f64::NAN);
    assert!(Loop::default().analyse(&ask).is_err());
}

fn serde_json_round(report: &Report) {
    let request = plc_runtime_client::analysis::Answer::Report(report.clone());
    let mut out = Vec::new();
    // Through the same writer Studio reads from.
    struct Once(Option<Report>);
    impl Analysis for Once {
        fn describe(&mut self, _: &str) -> Description {
            Description::default()
        }
        fn analyse(&mut self, _: &Analyse) -> std::result::Result<Report, String> {
            Ok(self.0.take().unwrap())
        }
    }
    plc_runtime_client::analysis::serve(&mut Once(Some(report.clone())), "{\"analyse\":{\"id\":1,\"language\":\"en\",\"times_s\":[],\"inputs\":{}}}\n".as_bytes(), &mut out).unwrap();
    assert!(out.starts_with(b"{\"report\"") && matches!(request, plc_runtime_client::analysis::Answer::Report(_)));
}

#[test]
fn the_description_is_sound() {
    let description = Loop::default().describe("en");
    description.check().unwrap();
    assert!(description.views.iter().all(|v| plc_runtime_client::analysis::ICONS.contains(&v.icon.as_str())));
    let report = Loop::default().analyse(&tuned()).unwrap();
    for panel in &description.panels {
        assert!(report.panels.contains_key(&panel.id), "{}", panel.id);
    }
}

#[test]
fn the_catalog_is_valid_and_has_every_text() {
    procerion_i18n::validate(CATALOG).unwrap();
    let source = include_str!("lib.rs");
    let mut wanted: Vec<&str> = Vec::new();
    for call in ["tr(", " format(", "\n    format(", "(format(", "[format("] {
        for (at, _) in source.match_indices(call) {
            if let Some(rest) = source[at + call.len()..].trim_start().strip_prefix('"') {
                wanted.push(rest.split('"').next().unwrap());
            }
        }
    }
    assert!(wanted.len() > 80, "{}", wanted.len());
    let keys: Vec<&str> = CATALOG.lines().filter_map(|l| l.split('\t').nth(1)).collect();
    let missing: std::collections::BTreeSet<&&str> = wanted.iter().filter(|w| !keys.contains(w)).collect();
    assert!(missing.is_empty(), "{missing:#?}");
}
