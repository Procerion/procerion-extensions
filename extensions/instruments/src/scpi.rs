//! Instruments that speak SCPI (IEEE 488.2) as text over the network (port 5025), a serial
//! port, or USB and GPIB through VISA: multimeters, power supplies, power analysers, data loggers. Only questions are sent,
//! never a command, so nothing is set on the instrument beyond what a question itself does.
use crate::link::{self, choice, text, when, Link, Pace, Settings};
use plc_runtime_client::instrument::{
    table_rows, Channel, Clock, Column, Connected, Description, Instrument, Samples, Setting,
    SettingKind, Start, FORMAT,
};
use procerion_i18n::{format, tr};
use std::time::{Duration, Instant};

const PORT: u16 = 5025;
const PERIODS: [f64; 10] = [0.02, 0.05, 0.1, 0.2, 0.5, 1., 2., 5., 10., 60.];
/// Longer than this is no line of numbers.
const MAX_ANSWER: usize = 64 * 1024;

/// A value of the answer to a question.
#[derive(Clone, Debug, PartialEq)]
struct Value {
    channel: Channel,
    question: String,
    /// Which of the numbers in the answer.
    place: usize,
}

#[derive(Default)]
pub struct Scpi {
    link: Option<Link>,
    rest: Vec<u8>,
    ending: &'static str,
    timeout: Duration,
    values: Vec<Value>,
    /// Those measured, in the order asked for.
    chosen: Vec<Value>,
    pace: Pace,
}

/// Why a text may not be sent; `*CAL?` and `*TST?` are questions that do something.
fn refused(question: &str) -> Option<String> {
    let parts: Vec<&str> = question.split(';').map(str::trim).collect();
    let sound = |part: &&str| {
        let header = part.split_whitespace().next().unwrap_or("");
        let word = header.to_ascii_uppercase();
        header.ends_with('?')
            && header.len() > 1
            && !["*CAL?", "*TST?"].contains(&word.as_str())
            && part.chars().all(|c| !c.is_control())
    };
    (!parts.iter().all(sound)).then(|| {
        format(
            "“{}” is not a question. Only questions that end with ? are sent, such as MEAS:VOLT:DC?.",
            &[question],
        )
    })
}

/// The numbers of an answer: `+1.23E-3,ON,"text"`. Overload (9.9E37) and not a number (9.91E37)
/// are no value.
fn numbers(answer: &str) -> Vec<f64> {
    answer
        .split([',', ';'])
        .map(|part| {
            let part = part.trim().trim_matches('"');
            match part.to_ascii_uppercase().as_str() {
                "ON" => return 1.,
                "OFF" => return 0.,
                _ => {}
            }
            // A unit may follow: `230.1V`, and an E that begins no exponent belongs to it.
            let end = part
                .char_indices()
                .find(|(_, c)| !matches!(c, '0'..='9' | '+' | '-' | '.' | 'e' | 'E'))
                .map_or(part.len(), |(at, _)| at);
            let number = part[..end].trim_end_matches(['e', 'E']);
            let value = number.parse().unwrap_or(f64::NAN);
            if value.abs() >= 9.8e37 {
                f64::NAN
            } else {
                value
            }
        })
        .collect()
}

/// The unit of what a multimeter measures, from its answer to `FUNC?`.
fn unit_of(function: &str) -> &'static str {
    let function = function.trim().trim_matches('"').to_ascii_uppercase();
    let first = function.split(':').next().unwrap_or("");
    match first {
        "VOLT" | "VOLTAGE" => "V",
        "CURR" | "CURRENT" => "A",
        "RES" | "FRES" | "RESISTANCE" | "FRESISTANCE" => "Ω",
        "FREQ" | "FREQUENCY" => "Hz",
        "PER" | "PERIOD" => "s",
        "CAP" | "CAPACITANCE" => "F",
        "TEMP" | "TEMPERATURE" => "°C",
        "POW" | "POWER" => "W",
        _ => "",
    }
}

fn columns() -> Vec<Column> {
    vec![
        Column {
            name: tr("Name").into(),
            ..Default::default()
        },
        Column {
            name: tr("Unit").into(),
            ..Default::default()
        },
        Column {
            name: tr("Question").into(),
            hint: tr("For example MEAS:VOLT:DC?. When an answer has several numbers, write the same question on a row for each.").into(),
            ..Default::default()
        },
    ]
}

/// The values the user's table asks for.
fn own(table: &str) -> Result<Vec<Value>, String> {
    let mut values: Vec<Value> = Vec::new();
    for row in table_rows(table, 3) {
        let [name, unit, question] = [0, 1, 2].map(|n| row[n].trim());
        if question.is_empty() {
            continue;
        }
        if let Some(why) = refused(question) {
            return Err(why);
        }
        let taken: Vec<String> = values.iter().map(|v| v.channel.id.clone()).collect();
        values.push(Value {
            place: values.iter().filter(|v| v.question == question).count(),
            question: question.into(),
            channel: Channel {
                id: link::identifier(name, &taken),
                name: if name.is_empty() { question } else { name }.into(),
                unit: unit.into(),
                on_off: false,
            },
        });
    }
    if values.is_empty() {
        return Err(tr("Write at least one question in the table.").into());
    }
    Ok(values)
}

impl Scpi {
    fn ask(&mut self, question: &str, timeout: Duration) -> Result<Option<String>, String> {
        let Some(link) = &mut self.link else {
            return Err(tr("The instrument is not connected.").into());
        };
        self.rest.clear();
        link.send(format!("{question}{}", self.ending).as_bytes())?;
        let deadline = Instant::now() + timeout;
        loop {
            // Some end their lines with LF, some with CR LF, a few with CR.
            let start = self.rest.iter().position(|b| !b.is_ascii_whitespace());
            if let Some(start) = start {
                let line = &self.rest[start..];
                if let Some(end) = line.iter().position(|b| matches!(b, b'\n' | b'\r')) {
                    return Ok(Some(
                        String::from_utf8_lossy(&line[..end]).trim().to_owned(),
                    ));
                }
            }
            if self.rest.len() > MAX_ANSWER {
                return Err(format(
                    "The answer to {} is not a line of text.",
                    &[question],
                ));
            }
            if !link.receive(&mut self.rest, deadline)? && Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }

    /// Asks every question of `values` once, and gives the numbers in their order.
    fn ask_all(&mut self, values: &[Value], strict: bool) -> Result<Vec<f64>, String> {
        let mut answers: Vec<(String, Vec<f64>)> = Vec::new();
        for value in values {
            if answers.iter().any(|(q, _)| *q == value.question) {
                continue;
            }
            let Some(answer) = self.ask(&value.question, self.timeout)? else {
                return Err(format(
                    "The instrument did not answer {} within {} s.",
                    &[&value.question, &self.timeout.as_secs_f64().to_string()],
                ));
            };
            let found = numbers(&answer);
            // An overload is fine, a text is not.
            if strict
                && !answer.contains(|c: char| c.is_ascii_digit())
                && found.iter().all(|v| v.is_nan())
            {
                return Err(format(
                    "The answer to {} is not a number: {}",
                    &[&value.question, &answer],
                ));
            }
            answers.push((value.question.clone(), found));
        }
        let of = |v: &Value| {
            let (_, found) = answers.iter().find(|(q, _)| *q == v.question)?;
            found.get(v.place).copied()
        };
        if strict {
            if let Some(missing) = values.iter().find(|v| of(v).is_none()) {
                return Err(format(
                    "The answer to {} has only {} numbers.",
                    &[&missing.question, &missing.place.to_string()],
                ));
            }
        }
        Ok(values.iter().map(|v| of(v).unwrap_or(f64::NAN)).collect())
    }
}

impl Instrument for Scpi {
    fn describe(&mut self, language: &str) -> Description {
        crate::speak(language);
        let mut settings = link::with_visa(link::settings(PORT, "8N1"));
        settings.extend([
            Setting {
                id: "ending".into(),
                name: tr("Line end").into(),
                hint: tr("What ends a question; most take LF").into(),
                standard: "LF".into(),
                kind: SettingKind::Choice(vec![
                    link::plain("LF"),
                    link::plain("CR LF"),
                    link::plain("CR"),
                ]),
                shown_when: when("connection", "serial"),
            },
            Setting {
                id: "timeout".into(),
                name: tr("Waits for an answer (s)").into(),
                hint: tr("A slow measurement needs more").into(),
                standard: "3".into(),
                kind: SettingKind::Number(0.2, 10.),
                ..Default::default()
            },
            Setting {
                id: "what".into(),
                name: tr("Reads").into(),
                standard: "read".into(),
                kind: SettingKind::Choice(vec![
                    choice("read", "What it is set to measure (READ?)"),
                    choice("fetch", "Its last measurement (FETCH?)"),
                    choice("own", "My own questions"),
                ]),
                ..Default::default()
            },
            Setting {
                id: "questions".into(),
                name: tr("Questions").into(),
                hint: tr("Only questions are sent. MEAS…? sets the instrument to that measurement, READ? and FETCH? leave it as it is.").into(),
                kind: SettingKind::Table(columns()),
                shown_when: when("what", "own"),
                ..Default::default()
            },
        ]);
        Description {
            format: FORMAT,
            settings,
        }
    }

    fn connect(&mut self, settings: &Settings) -> Result<Connected, String> {
        self.link = None;
        let question = match text(settings, "what") {
            "own" => None,
            "fetch" => Some("FETC?"),
            _ => Some("READ?"),
        };
        let mut values = match question {
            None => own(text_raw(settings, "questions"))?,
            Some(question) => vec![Value {
                channel: Channel {
                    id: "Value".into(),
                    name: tr("Measured value").into(),
                    ..Default::default()
                },
                question: question.into(),
                place: 0,
            }],
        };
        let serial = text(settings, "connection") == "serial";
        self.ending = match text(settings, "ending") {
            _ if !serial => "\n",
            "CR LF" => "\r\n",
            "CR" => "\r",
            _ => "\n",
        };
        let seconds: f64 = text(settings, "timeout").parse().unwrap_or(3.);
        self.timeout = Duration::from_secs_f64(seconds.clamp(0.2, 10.));
        self.link = Some(Link::open(settings, PORT)?);
        let Some(identity) = self.ask("*IDN?", Duration::from_secs(3))? else {
            self.link = None;
            return Err(tr("The port is open, but nothing answers *IDN?. Check the address, the baud rate and that the instrument is set to SCPI.").into());
        };
        if question.is_some() {
            match self.ask("FUNC?", Duration::from_secs(1))? {
                Some(function) => values[0].channel.unit = unit_of(&function).into(),
                // It does not know the question; an answer that comes late must not be taken for
                // the next one's.
                None => self.link = Some(Link::open(settings, PORT)?),
            }
        }
        self.ask_all(&values, true)?;
        self.values = values;
        Ok(Connected {
            identity,
            channels: self.values.iter().map(|v| v.channel.clone()).collect(),
            periods_s: PERIODS.to_vec(),
            period_s: 0.5,
        })
    }

    fn start(&mut self, start: &Start, clock: &Clock) -> Result<(), String> {
        let find = |id: &String| {
            let value = self.values.iter().find(|v| v.channel.id == *id);
            value
                .cloned()
                .ok_or_else(|| format("The instrument has no channel {}.", &[id]))
        };
        self.chosen = start.channels.iter().map(find).collect::<Result<_, _>>()?;
        self.pace = Pace::begin(start.period_s, clock);
        Ok(())
    }

    fn read(&mut self, clock: &Clock) -> Result<Option<Samples>, String> {
        if !self.pace.due(clock) {
            return Ok(None);
        }
        let chosen = std::mem::take(&mut self.chosen);
        let asked = clock.now_s();
        let values = self.ask_all(&chosen, false);
        let answered = clock.now_s();
        self.chosen = chosen;
        Ok(Some(crate::one_row(asked, answered, values?)))
    }
}

/// A table's cells may begin or end with a space that means nothing, but its tabs count.
fn text_raw<'a>(settings: &'a Settings, id: &str) -> &'a str {
    settings.get(id).map_or("", String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_questions_are_sent() {
        for sound in [
            "READ?",
            "meas:volt:dc? 10,0.001",
            "*IDN?",
            "VOLT?;CURR?",
            ":FETC:VOLT?",
        ] {
            assert_eq!(refused(sound), None, "{sound}");
        }
        for wrong in [
            "*RST",
            "OUTP ON",
            "VOLT 5;VOLT?",
            "*CAL?",
            "*tst?",
            "?",
            "VOLT?;",
            "VOLT ?",
        ] {
            assert!(refused(wrong).is_some(), "{wrong}");
        }
    }

    #[test]
    fn answers_become_numbers() {
        assert_eq!(numbers("+1.230E-03, 5,ON"), [1.23e-3, 5., 1.]);
        assert_eq!(numbers("230.1V"), [230.1]);
        assert!(numbers("9.90000000E+37")[0].is_nan() && numbers("+9.91E+37")[0].is_nan());
        assert!(numbers("\"VOLT\"")[0].is_nan());
        assert_eq!(unit_of("\"VOLT:DC\""), "V");
        assert_eq!(unit_of("FRES"), "Ω");
    }
}
