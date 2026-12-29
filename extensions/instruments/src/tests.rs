use crate::simulated::{Simulated, AMPS, LAG_DEGREES, VOLTS};
use plc_runtime_client::instrument::{Clock, Instrument, Start};
use std::collections::BTreeMap;

fn settings(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Every channel of a model for about `seconds`, at its fastest or standard period.
fn measure(model: &str, period: Option<f64>, seconds: f64) -> (Vec<f64>, Vec<Vec<f64>>) {
    let mut instrument = Simulated::default();
    let connected = instrument
        .connect(&settings(&[("model", model), ("noise", "0")]))
        .unwrap();
    connected.check().unwrap();
    let clock = Clock::default();
    let channels: Vec<String> = connected.channels.iter().map(|c| c.id.clone()).collect();
    instrument
        .start(
            &Start {
                channels: channels.clone(),
                period_s: period.unwrap_or(connected.period_s),
            },
            &clock,
        )
        .unwrap();
    let (mut times, mut values) = (Vec::new(), vec![Vec::new(); channels.len()]);
    while times.last().is_none_or(|t| t - times[0] < seconds) {
        if let Some(samples) = instrument.read(&clock).unwrap() {
            samples.check(channels.len()).unwrap();
            assert!(
                *samples.times_s.last().unwrap() <= clock.now_s(),
                "a sample from the future"
            );
            times.extend(samples.times_s);
            for (all, new) in values.iter_mut().zip(samples.values) {
                all.extend(new);
            }
        }
    }
    (times, values)
}

#[test]
fn the_power_analyser_gives_its_voltage_current_and_power() {
    let (times, values) = measure("power", Some(0.0005), 0.19);
    assert!(times
        .windows(2)
        .all(|t| (t[1] - t[0] - 0.0005).abs() < 1e-9));
    // Whole periods of 50 Hz: 40 samples each.
    let rows = times.len() / 40 * 40;
    let mean = |f: &dyn Fn(usize) -> f64| (0..rows).map(f).sum::<f64>() / rows as f64;
    let rms = |c: usize| mean(&|i| values[c][i].powi(2)).sqrt();
    // The fifth harmonic adds 0.02 % to the voltage and 0.5 % to the current.
    assert!((rms(0) - VOLTS * 1.0002).abs() < 0.05, "{}", rms(0));
    assert!((rms(5) - AMPS * 1.005).abs() < 0.01, "{}", rms(5));
    let power = mean(&|i| values[0][i] * values[3][i]);
    // 2 % of 10 % in the fifth, which lags five times as much less the turn of the angle.
    let fundamental = VOLTS * AMPS * LAG_DEGREES.to_radians().cos();
    assert!(
        (power - fundamental).abs() < VOLTS * AMPS * 0.0021,
        "{power} {fundamental}"
    );
}

#[test]
fn a_slow_instrument_sends_each_sample_when_it_is_taken() {
    let (times, values) = measure("meter", Some(0.02), 0.2);
    assert!(times.windows(2).all(|t| (t[1] - t[0] - 0.02).abs() < 1e-9));
    assert!(values[0].iter().all(|v| (4.4..5.6).contains(v)));
    let mut air = Simulated::default();
    let connected = air.connect(&settings(&[])).unwrap();
    assert_eq!(
        connected
            .channels
            .iter()
            .map(|c| c.unit.as_str())
            .collect::<Vec<_>>(),
        ["°C", "%", "Pa", "m³/h"]
    );
    let wrong = Start {
        channels: vec!["UL1".into()],
        period_s: 0.5,
    };
    assert!(air.start(&wrong, &Clock::default()).is_err());
}

#[test]
fn the_contact_can_be_lost() {
    let mut instrument = Simulated::default();
    instrument
        .connect(&settings(&[("model", "meter"), ("lost_after", "0.1")]))
        .unwrap();
    let clock = Clock::default();
    instrument
        .start(
            &Start {
                channels: vec!["Value".into()],
                period_s: 0.02,
            },
            &clock,
        )
        .unwrap();
    let error = loop {
        if let Err(error) = instrument.read(&clock) {
            break error;
        }
    };
    assert!(!error.is_empty() && clock.now_s() < 5.);
}

#[test]
fn the_settings_and_every_text_are_sound() {
    Simulated::default().describe("en").check().unwrap();
    procerion_i18n::validate(crate::CATALOG).unwrap();
    let source = include_str!("simulated.rs");
    let keys: Vec<&str> = crate::CATALOG
        .lines()
        .filter_map(|l| l.split('\t').nth(1))
        .collect();
    let mut wanted = 0;
    for call in ["tr(\"", " format(\"", "(format(\"", "choice(\""] {
        for (at, _) in source.match_indices(call) {
            let rest = &source[at + call.len()..];
            // `choice("value", "Name")`: the second text.
            let rest = if call == "choice(\"" {
                rest.split("\", \"").nth(1).unwrap()
            } else {
                rest
            };
            let text = rest.split('"').next().unwrap();
            assert!(keys.contains(&text), "no translation of {text}");
            wanted += 1;
        }
    }
    assert!(wanted > 12, "{wanted}");
}
