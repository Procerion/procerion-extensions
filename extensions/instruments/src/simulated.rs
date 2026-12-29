//! An instrument that is not there: what a hand-held air meter, a power analyser and a
//! multimeter would send, with noise, worked out from the clock. It can lose its contact, to see
//! what the scope does then.
use plc_runtime_client::instrument::{
    Channel, Choice, Clock, Connected, Description, Instrument, Samples, Setting, SettingKind,
    Start,
};
use procerion_i18n::{format, tr};
use std::collections::BTreeMap;
use std::f64::consts::TAU;
use std::time::Duration;

/// How long a fast instrument collects before it sends.
const BLOCK_S: f64 = 0.1;
/// How long a read may wait.
const WAIT: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Model {
    #[default]
    Air,
    Power,
    Meter,
}

/// The mains voltage and current of the power analyser (rms), and how far the current lags.
pub const VOLTS: f64 = 230.;
pub const AMPS: f64 = 10.;
pub const LAG_DEGREES: f64 = 30.;

impl Model {
    fn of(value: &str) -> Self {
        match value {
            "power" => Model::Power,
            "meter" => Model::Meter,
            _ => Model::Air,
        }
    }

    /// Id, name, unit.
    fn channels(self) -> Vec<(&'static str, String, &'static str)> {
        match self {
            Model::Air => vec![
                ("Temperature", tr("Air temperature").into(), "°C"),
                ("Humidity", tr("Relative humidity").into(), "%"),
                ("Pressure", tr("Duct pressure").into(), "Pa"),
                ("Airflow", tr("Airflow").into(), "m³/h"),
            ],
            Model::Power => (1..=3)
                .map(|n| {
                    (
                        ["UL1", "UL2", "UL3"][n - 1],
                        format("Voltage L{}", &[&n.to_string()]),
                        "V",
                    )
                })
                .chain((1..=3).map(|n| {
                    (
                        ["IL1", "IL2", "IL3"][n - 1],
                        format("Current L{}", &[&n.to_string()]),
                        "A",
                    )
                }))
                .collect(),
            Model::Meter => vec![("Value", tr("Voltage").into(), "V")],
        }
    }

    fn periods(self) -> (&'static [f64], f64) {
        match self {
            Model::Air => (&[0.1, 0.2, 0.5, 1., 2., 5., 10.], 0.5),
            Model::Power => (&[0.0001, 0.0002, 0.0005, 0.001], 0.0002),
            Model::Meter => (&[0.02, 0.05, 0.1, 0.2, 0.5, 1., 2., 5., 10.], 0.1),
        }
    }

    /// The value of a channel at `t`, `noise` between −1 and 1.
    fn value(self, channel: &str, t: f64, noise: f64) -> f64 {
        // A valve or a fan that is moved every minute, and air that follows it with a time
        // constant: something to tune.
        let answer = |tau: f64| {
            let since = t.rem_euclid(60.);
            let (from, to) = if (t / 60.).rem_euclid(2.) < 1. {
                (0., 1.)
            } else {
                (1., 0.)
            };
            to + (from - to) * (-since / tau).exp()
        };
        let phase = |n: usize| -(n as f64) * TAU / 3.;
        let wave = |angle: f64| angle.sin();
        match channel {
            "Temperature" => 18. + 3. * answer(12.) + 0.03 * noise,
            "Humidity" => 45. - 6. * answer(12.) + 0.2 * noise,
            "Pressure" => 180. + 60. * answer(3.) + 1.5 * noise,
            "Airflow" => 1450. + 420. * answer(3.) + 8. * noise,
            "Value" => 5. + 0.5 * (TAU * 0.1 * t).sin() + 0.002 * noise,
            _ => {
                let n = channel
                    .bytes()
                    .last()
                    .map_or(0, |b| usize::from(b.saturating_sub(b'1')));
                let angle = TAU * 50. * t + phase(n);
                if channel.starts_with('U') {
                    let peak = VOLTS * std::f64::consts::SQRT_2;
                    peak * (wave(angle) + 0.02 * wave(5. * angle)) + 0.2 * noise
                } else {
                    let peak = AMPS * std::f64::consts::SQRT_2;
                    let angle = angle - LAG_DEGREES.to_radians();
                    peak * (wave(angle) + 0.1 * wave(5. * angle)) + 0.02 * noise
                }
            }
        }
    }
}

#[derive(Default)]
pub struct Simulated {
    model: Model,
    noise: f64,
    /// Seconds of measuring before the contact is lost; none with 0.
    lost_after: f64,
    channels: Vec<String>,
    period: f64,
    started: f64,
    /// The next sample's number: its time is `started` + number × period, so none drifts.
    next: u64,
    seed: u64,
}

impl Simulated {
    /// Between −1 and 1, the same sequence every time.
    fn random(&mut self) -> f64 {
        self.seed = self
            .seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.seed >> 33) as f64 / f64::from(1_u32 << 30) - 1.
    }
    fn time(&self, number: u64) -> f64 {
        self.started + number as f64 * self.period
    }
}

impl Instrument for Simulated {
    fn describe(&mut self, language: &str) -> Description {
        crate::speak(language);
        let choice = |value: &str, name: &str| Choice {
            value: value.into(),
            name: tr(name).into(),
        };
        Description {
            // Nothing here is newer, so Studio 0.999.371 takes it too.
            format: 1,
            settings: vec![
                Setting {
                    id: "model".into(),
                    name: tr("Instrument").into(),
                    standard: "air".into(),
                    kind: SettingKind::Choice(vec![
                        choice(
                            "air",
                            "Air meter (temperature, humidity, pressure, airflow)",
                        ),
                        choice("power", "Power analyser (three voltages and currents)"),
                        choice("meter", "Multimeter (one voltage)"),
                    ]),
                    ..Default::default()
                },
                Setting {
                    id: "noise".into(),
                    name: tr("Noise").into(),
                    hint: tr("1 is what such an instrument usually has, 0 is none").into(),
                    standard: "1".into(),
                    kind: SettingKind::Number(0., 20.),
                    ..Default::default()
                },
                Setting {
                    id: "lost_after".into(),
                    name: tr("Loses contact after (s)").into(),
                    hint: tr("To see what happens when a cable comes loose; 0: never").into(),
                    standard: "0".into(),
                    kind: SettingKind::Number(0., 3600.),
                    ..Default::default()
                },
            ],
        }
    }

    fn connect(&mut self, settings: &BTreeMap<String, String>) -> Result<Connected, String> {
        let number = |id: &str| {
            settings
                .get(id)
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.)
        };
        self.model = Model::of(settings.get("model").map_or("", String::as_str));
        self.noise = settings.get("noise").map_or(1., |_| number("noise"));
        self.lost_after = number("lost_after");
        let (periods, standard) = self.model.periods();
        let name = match self.model {
            Model::Air => "SIM-AIR",
            Model::Power => "SIM-POWER",
            Model::Meter => "SIM-DMM",
        };
        Ok(Connected {
            identity: format!("Procerion, {name}, {}", tr("simulated")),
            channels: self
                .model
                .channels()
                .into_iter()
                .map(|(id, name, unit)| Channel {
                    id: id.into(),
                    name,
                    unit: unit.into(),
                    on_off: false,
                })
                .collect(),
            periods_s: periods.to_vec(),
            period_s: standard,
        })
    }

    fn start(&mut self, start: &Start, clock: &Clock) -> Result<(), String> {
        let known = self.model.channels();
        if let Some(id) = start
            .channels
            .iter()
            .find(|id| !known.iter().any(|(k, ..)| k == id))
        {
            return Err(format("The instrument has no channel {}.", &[id]));
        }
        if !self.model.periods().0.contains(&start.period_s) {
            return Err(tr("The instrument cannot measure that often.").into());
        }
        self.channels = start.channels.clone();
        self.period = start.period_s;
        self.started = clock.now_s();
        self.next = 0;
        self.seed = 1;
        Ok(())
    }

    fn read(&mut self, clock: &Clock) -> Result<Option<Samples>, String> {
        // A fast one sends blocks, a slow one each sample.
        let block = ((BLOCK_S / self.period).round() as u64).max(1);
        if !clock.sleep_until(self.time(self.next + block - 1), WAIT) {
            return Ok(None);
        }
        if self.lost_after > 0. && clock.now_s() - self.started > self.lost_after {
            return Err(tr("The simulated instrument lost its contact.").into());
        }
        // After a pause of the computer: what is old is not made up for.
        let due = ((clock.now_s() - self.started) / self.period) as u64;
        if due > self.next + 50 * block {
            self.next = due - block;
        }
        let times_s: Vec<f64> = (self.next..self.next + block)
            .map(|n| self.time(n))
            .collect();
        self.next += block;
        let values = self
            .channels
            .clone()
            .iter()
            .map(|channel| {
                times_s
                    .iter()
                    .map(|t| {
                        let noise = self.noise * self.random();
                        self.model.value(channel, *t, noise)
                    })
                    .collect()
            })
            .collect();
        Ok(Some(Samples {
            times_s,
            values,
            ..Default::default()
        }))
    }
}
