use crate::modbus::Modbus;
use crate::scpi::Scpi;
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

/// A device on 127.0.0.1 that answers with `answer` what it has got, one connection after
/// another. None: no answer.
fn device(mut answer: impl FnMut(&[u8]) -> Option<Vec<u8>> + Send + 'static) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut buffer = [0; 512];
            while let Ok(count @ 1..) = stream.read(&mut buffer) {
                if let Some(bytes) = answer(&buffer[..count]) {
                    // In two pieces, as a slow network gives them.
                    let half = bytes.len() / 2;
                    let _ = stream.write_all(&bytes[..half]);
                    std::thread::sleep(std::time::Duration::from_millis(2));
                    if stream.write_all(&bytes[half..]).is_err() {
                        break;
                    }
                }
            }
        }
    });
    address
}

/// The rows an instrument gives when it is asked for all its channels.
fn rows(instrument: &mut impl Instrument, channels: Vec<String>, count: usize) -> Vec<Vec<f64>> {
    let clock = Clock::default();
    let start = Start {
        channels: channels.clone(),
        period_s: 0.02,
    };
    instrument.start(&start, &clock).unwrap();
    let mut rows = Vec::new();
    let mut last = -1.;
    while rows.len() < count {
        if let Some(samples) = instrument.read(&clock).unwrap() {
            samples.check(channels.len()).unwrap();
            assert!(samples.times_s[0] > last && samples.uncertainty_s < 1.);
            last = samples.times_s[0];
            rows.push(samples.values.iter().map(|v| v[0]).collect());
        }
    }
    rows
}

#[test]
fn a_multimeter_is_asked_what_it_measures() {
    let address = device(|asked| {
        let text = std::str::from_utf8(asked).unwrap();
        assert!(text.ends_with('\n'));
        Some(match text.trim() {
            "*IDN?" => b"Example,DMM,1234,1.0\r\n".to_vec(),
            "FUNC?" => b"\"VOLT\"\n".to_vec(),
            "READ?" => b"+2.30100000E+02\n".to_vec(),
            other => panic!("{other}"),
        })
    });
    let mut meter = Scpi::default();
    let connected = meter.connect(&settings(&[("address", &address)])).unwrap();
    connected.check().unwrap();
    assert_eq!(connected.identity, "Example,DMM,1234,1.0");
    assert_eq!(connected.channels[0].unit, "V");
    assert_eq!(rows(&mut meter, vec!["Value".into()], 3), [[230.1]; 3]);
}

#[test]
fn own_questions_share_an_answer_and_a_silent_one_is_named() {
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let asked = count.clone();
    let address = device(
        move |bytes| match std::str::from_utf8(bytes).unwrap().trim() {
            "*IDN?" => Some(b"Example,PSU\n".to_vec()),
            "MEAS:ALL?" => {
                asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Some(b"12.0,9.9E37,1\n".to_vec())
            }
            _ => None,
        },
    );
    let table = "Spenning\tV\tMEAS:ALL?\nStrøm\tA\tMEAS:ALL?";
    let mut supply = Scpi::default();
    let mut given = settings(&[
        ("address", &address),
        ("what", "own"),
        ("timeout", "0.2"),
        ("questions", table),
    ]);
    let connected = supply.connect(&given).unwrap();
    let ids: Vec<String> = connected.channels.iter().map(|c| c.id.clone()).collect();
    assert_eq!(ids, ["Spenning", "Stroem"]);
    let before = count.load(std::sync::atomic::Ordering::Relaxed);
    let measured = rows(&mut supply, vec!["Stroem".into(), "Spenning".into()], 2);
    assert!(measured[1][0].is_nan() && measured[1][1] == 12.);
    assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed) - before, 2);
    given.insert("questions".into(), "X\t\tFOO?".into());
    assert!(supply.connect(&given).unwrap_err().contains("FOO?"));
    given.insert("questions".into(), "X\t\t*RST".into());
    assert!(supply.connect(&given).unwrap_err().contains("*RST"));
}

/// A meter with register n = n, but none from 1000; the answer to every fifth question is lost.
fn meter() -> impl FnMut(&[u8]) -> Option<Vec<u8>> + Send + 'static {
    let mut asked = 0;
    move |frame| {
        asked += 1;
        let (unit, function) = (frame[6], frame[7]);
        let word = |at: usize| u16::from_be_bytes([frame[at], frame[at + 1]]);
        let (first, count) = (word(8), word(10));
        assert_eq!(unit, 7);
        let mut pdu = vec![unit, function];
        if first >= 1000 {
            pdu = vec![unit, function | 0x80, 2];
        } else if function < 3 {
            pdu.extend([1, 0b10]);
        } else {
            pdu.push(count as u8 * 2);
            pdu.extend((first..first + count).flat_map(u16::to_be_bytes));
        }
        let mut answer = frame[..4].to_vec();
        answer.extend((pdu.len() as u16).to_be_bytes());
        answer.extend(pdu);
        (asked % 5 != 0).then_some(answer)
    }
}

#[test]
fn a_meter_is_read_by_the_users_list() {
    let address = device(meter());
    let table = "Teller\tkWh\tholding\t2\tuint32\t0,1\nLav\t\tholding\t2\tuint32-swapped\t\nEn\tA\tinput\t5\tint16\t1\nRele\t\tcoil\t1\t\t";
    let mut given = settings(&[("address", &address), ("unit", "7"), ("values", table)]);
    let mut meter = Modbus::default();
    let connected = meter.connect(&given).unwrap();
    connected.check().unwrap();
    assert!(connected.channels[3].on_off);
    let ids: Vec<String> = connected.channels.iter().map(|c| c.id.clone()).collect();
    let row = &rows(&mut meter, ids, 2)[1];
    assert!(
        (row[0] - f64::from(0x0002_0003) * 0.1).abs() < 1e-6,
        "{row:?}"
    );
    assert_eq!(row[1], f64::from(0x0003_0002));
    assert_eq!(row[2], 5.);
    given.insert("values".into(), "Feil\t\tinput\t1000\treal\t1".into());
    let refused = meter.connect(&given).unwrap_err();
    assert!(
        refused.contains("Feil") && refused.contains('2'),
        "{refused}"
    );
    given.insert("values".into(), "Feil\t\tinput\t40001x\treal\t1".into());
    assert!(meter.connect(&given).is_err());
}

#[test]
fn the_energy_meters_have_their_channels() {
    let address = device(meter());
    for (model, channels) in [("sdm630", 16), ("sdm120", 9)] {
        let mut meter = Modbus::default();
        let connected = meter
            .connect(&settings(&[
                ("address", &address),
                ("unit", "7"),
                ("model", model),
            ]))
            .unwrap();
        connected.check().unwrap();
        assert_eq!(connected.channels.len(), channels, "{model}");
        assert_eq!(connected.channels[0].id, "UL1");
    }
}

#[test]
fn nobody_there_is_told_at_once() {
    let since = std::time::Instant::now();
    // A port that was free a moment ago.
    let free = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    for given in [
        settings(&[("address", &free.to_string())]),
        settings(&[]),
        settings(&[("connection", "serial"), ("port", "COM250")]),
    ] {
        assert!(!Scpi::default().connect(&given).unwrap_err().is_empty());
        assert!(!Modbus::default().connect(&given).unwrap_err().is_empty());
    }
    assert!(since.elapsed().as_secs() < 12);
}

/// Every text a source shows has its row.
#[test]
fn the_settings_and_every_text_are_sound() {
    Simulated::default().describe("en").check().unwrap();
    Scpi::default().describe("en").check().unwrap();
    Modbus::default().describe("en").check().unwrap();
    procerion_i18n::validate(crate::CATALOG).unwrap();
    let keys: Vec<&str> = crate::CATALOG
        .lines()
        .filter_map(|l| l.split('\t').nth(1))
        .collect();
    let mut wanted = 0;
    for source in [
        include_str!("simulated.rs"),
        include_str!("link.rs"),
        include_str!("scpi.rs"),
        include_str!("modbus.rs"),
        include_str!("visa.rs"),
    ] {
        // Without the breaks a formatter puts after a parenthesis or a comma.
        let source = source.split("#[cfg(test)]").next().unwrap();
        let source = source
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .replace("( \"", "(\"");
        for (call, place) in [
            (" tr(\"", 0),
            ("(tr(\"", 0),
            (" format(\"", 0),
            ("(format(\"", 0),
            ("choice(\"", 1),
            ("column(\"", 0),
            ("more(\"", 1),
        ] {
            for (at, _) in source.match_indices(call) {
                let text = source[at + call.len()..].split('"').nth(place * 2).unwrap();
                assert!(keys.contains(&text), "no translation of {text}");
                wanted += 1;
            }
        }
    }
    assert!(wanted > 90, "{wanted}");
}
