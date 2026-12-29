//! Meters that speak Modbus, over TCP or RTU: energy meters with their registers known, and a
//! table for any other. Only the four functions that read are used.
use crate::link::{self, choice, text, when, Link, Pace, Settings};
use plc_runtime_client::instrument::{
    table_rows, Channel, Clock, Column, Connected, Description, Instrument, Samples, Setting,
    SettingKind, Start, FORMAT,
};
use procerion_i18n::{format, tr};
use std::time::{Duration, Instant};

const PORT: u16 = 502;
const PERIODS: [f64; 10] = [0.02, 0.05, 0.1, 0.2, 0.5, 1., 2., 5., 10., 60.];
/// The most registers in one question.
const MAX_REGISTERS: u16 = 120;
const TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Bit,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Real,
}

#[derive(Clone, Debug, PartialEq)]
struct Value {
    channel: Channel,
    /// 1 coils, 2 discrete inputs, 3 holding registers, 4 input registers.
    function: u8,
    address: u16,
    format: Format,
    /// The low word stands first.
    swapped: bool,
    factor: f64,
}

impl Value {
    fn registers(&self) -> u16 {
        match self.format {
            Format::Int32 | Format::Uint32 | Format::Real => 2,
            _ => 1,
        }
    }

    fn of(&self, words: &[u16]) -> f64 {
        let long = match words {
            [a, b] if self.swapped => u32::from(*b) << 16 | u32::from(*a),
            [a, b] => u32::from(*a) << 16 | u32::from(*b),
            _ => 0,
        };
        let raw = match self.format {
            Format::Bit => return f64::from(words[0]),
            Format::Int16 => f64::from(words[0] as i16),
            Format::Uint16 => f64::from(words[0]),
            Format::Int32 => f64::from(long as i32),
            Format::Uint32 => f64::from(long),
            Format::Real => f64::from(f32::from_bits(long)),
        };
        if raw.is_finite() {
            raw * self.factor
        } else {
            f64::NAN
        }
    }
}

/// Values that are read with one question: neighbours of the same kind.
#[derive(Clone, Debug, PartialEq)]
struct Block {
    function: u8,
    first: u16,
    count: u16,
    /// Where each value stands: its place in the list, and in the block.
    parts: Vec<(usize, usize)>,
}

fn blocks(values: &[Value]) -> Vec<Block> {
    let mut order: Vec<usize> = (0..values.len()).collect();
    order.sort_by_key(|i| (values[*i].function, values[*i].address));
    let mut found: Vec<Block> = Vec::new();
    for i in order {
        let value = &values[i];
        let end = u32::from(value.address) + u32::from(value.registers());
        if let Some(block) = found.last_mut() {
            let after = u32::from(block.first) + u32::from(block.count);
            // A gap is not read: many meters refuse registers they do not have.
            if block.function == value.function
                && u32::from(value.address) <= after
                && end - u32::from(block.first) <= u32::from(MAX_REGISTERS)
            {
                block.count = (after.max(end) - u32::from(block.first)) as u16;
                block
                    .parts
                    .push((i, usize::from(value.address - block.first)));
                continue;
            }
        }
        found.push(Block {
            function: value.function,
            first: value.address,
            count: value.registers(),
            parts: vec![(i, 0)],
        });
    }
    found
}

/// The registers of Eastron's SDM meters: input registers, IEEE 754, the high word first.
fn eastron(three_phase: bool) -> Vec<Value> {
    let mut list: Vec<(String, String, &str, u16)> = Vec::new();
    let phases: u16 = if three_phase { 3 } else { 1 };
    // A one-phase meter has the first phase of each kind at the same places.
    for (n, kind) in ["UL", "IL", "PL"].into_iter().enumerate() {
        for phase in 0..phases {
            let number = (phase + 1).to_string();
            let name = match kind {
                "UL" => format("Voltage L{}", &[&number]),
                "IL" => format("Current L{}", &[&number]),
                _ => format("Power L{}", &[&number]),
            };
            list.push((
                format!("{kind}{number}"),
                name,
                ["V", "A", "W"][n],
                n as u16 * 6 + phase * 2,
            ));
        }
    }
    let mut more = |id: &str, name: &str, unit: &'static str, address: u16| {
        list.push((id.into(), tr(name).into(), unit, address));
    };
    if three_phase {
        more("P", "Total power", "W", 52);
        more("S", "Total apparent power", "VA", 56);
        more("Q", "Total reactive power", "var", 60);
        more("PF", "Power factor", "", 62);
    } else {
        more("S", "Apparent power", "VA", 18);
        more("Q", "Reactive power", "var", 24);
        more("PF", "Power factor", "", 30);
    }
    more("Frequency", "Frequency", "Hz", 70);
    more("EnergyIn", "Energy imported", "kWh", 72);
    more("EnergyOut", "Energy exported", "kWh", 74);
    list.into_iter()
        .map(|(id, name, unit, address)| Value {
            channel: Channel {
                id,
                name,
                unit: unit.into(),
                on_off: false,
            },
            function: 4,
            address,
            format: Format::Real,
            swapped: false,
            factor: 1.,
        })
        .collect()
}

fn columns() -> Vec<Column> {
    let column = |name: &str| Column {
        name: tr(name).into(),
        ..Default::default()
    };
    vec![
        column("Name"),
        column("Unit"),
        Column {
            standard: "input".into(),
            choices: vec![
                choice("input", "Input register (4)"),
                choice("holding", "Holding register (3)"),
                choice("discrete", "Discrete input (2)"),
                choice("coil", "Coil (1)"),
            ],
            ..column("Kind")
        },
        Column {
            hint: tr("As it is sent, from 0. A list that calls the first holding register 40001 or 1, has it at 0.").into(),
            ..column("Address")
        },
        Column {
            standard: "real".into(),
            choices: vec![
                choice("real", "REAL (32 bits)"),
                choice("int16", "INT (16 bits)"),
                choice("uint16", "UINT (16 bits)"),
                choice("int32", "DINT (32 bits)"),
                choice("uint32", "UDINT (32 bits)"),
                choice("real-swapped", "REAL, low word first"),
                choice("int32-swapped", "DINT, low word first"),
                choice("uint32-swapped", "UDINT, low word first"),
            ],
            ..column("Format")
        },
        Column {
            hint: tr("The value is multiplied by this, for example 0.1").into(),
            standard: "1".into(),
            ..column("Factor")
        },
    ]
}

fn own(table: &str) -> Result<Vec<Value>, String> {
    let mut values: Vec<Value> = Vec::new();
    for row in table_rows(table, 6) {
        let cells: Vec<&str> = row.iter().map(|c| c.trim()).collect();
        let (name, address) = (cells[0], cells[3]);
        if name.is_empty() && address.is_empty() {
            continue;
        }
        let number = address.parse().map_err(|_| {
            format(
                "The address of {} is a number from 0 to 65535, not “{}”.",
                &[name, address],
            )
        })?;
        let factor = match cells[5].replace(',', ".") {
            empty if empty.is_empty() => 1.,
            given => given
                .parse()
                .ok()
                .filter(|f: &f64| f.is_finite())
                .ok_or_else(|| format("The factor of {} is not a number: {}", &[name, cells[5]]))?,
        };
        let function = match cells[2] {
            "coil" => 1,
            "discrete" => 2,
            "holding" => 3,
            _ => 4,
        };
        let plain = cells[4].trim_end_matches("-swapped");
        let format_ = match plain {
            _ if function < 3 => Format::Bit,
            "int16" => Format::Int16,
            "uint16" => Format::Uint16,
            "int32" => Format::Int32,
            "uint32" => Format::Uint32,
            _ => Format::Real,
        };
        let taken: Vec<String> = values.iter().map(|v| v.channel.id.clone()).collect();
        let value = Value {
            channel: Channel {
                id: link::identifier(name, &taken),
                name: if name.is_empty() { address } else { name }.into(),
                unit: cells[1].into(),
                on_off: format_ == Format::Bit,
            },
            function,
            address: number,
            format: format_,
            swapped: plain != cells[4],
            factor,
        };
        if u32::from(number) + u32::from(value.registers()) > 65_536 {
            return Err(format(
                "The address of {} is a number from 0 to 65535, not “{}”.",
                &[name, address],
            ));
        }
        values.push(value);
    }
    if values.is_empty() {
        return Err(tr("Write at least one value in the table.").into());
    }
    Ok(values)
}

fn crc(bytes: &[u8]) -> [u8; 2] {
    let mut crc = 0xFFFF_u16;
    for byte in bytes {
        crc ^= u16::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                crc >> 1 ^ 0xA001
            } else {
                crc >> 1
            };
        }
    }
    crc.to_le_bytes()
}

/// The function and its data when a whole RTU answer has come.
fn rtu_body(answer: &[u8], unit: u8) -> Result<Option<Vec<u8>>, Failure> {
    // Unit, function, then the exception or the number of bytes.
    let &[from, function, next, ..] = answer else {
        return Ok(None);
    };
    let length = if function & 0x80 != 0 {
        3
    } else {
        3 + usize::from(next)
    };
    if answer.len() < length + 2 {
        return Ok(None);
    }
    if from != unit || crc(&answer[..length]) != answer[length..length + 2] {
        return Err(Failure::Silent);
    }
    Ok(Some(answer[1..length].to_vec()))
}

/// The same over TCP. An answer that came too late belongs to an earlier question and is dropped.
fn tcp_body(answer: &mut Vec<u8>, transaction: u16) -> Option<Vec<u8>> {
    while answer.len() >= 6 {
        let length = 6 + usize::from(u16::from_be_bytes([answer[4], answer[5]]));
        if answer.len() < length {
            return None;
        }
        let frame: Vec<u8> = answer.drain(..length).collect();
        if frame[..2] == transaction.to_be_bytes() && length >= 9 {
            return Some(frame[7..].to_vec());
        }
    }
    None
}

/// Why a question got no values.
#[derive(Debug, PartialEq)]
enum Failure {
    /// The meter answered that it will not.
    Exception(u8),
    Silent,
    Lost(String),
}

#[derive(Default)]
pub struct Modbus {
    link: Option<Link>,
    unit: u8,
    transaction: u16,
    values: Vec<Value>,
    chosen: Vec<Value>,
    pace: Pace,
}

impl Modbus {
    fn read_block(&mut self, block: &Block) -> Result<Vec<u16>, Failure> {
        let Some(link) = &mut self.link else {
            return Err(Failure::Lost(tr("The instrument is not connected.").into()));
        };
        let mut pdu = vec![self.unit, block.function];
        pdu.extend(block.first.to_be_bytes());
        pdu.extend(block.count.to_be_bytes());
        let serial = link.is_serial();
        if serial {
            let sum = crc(&pdu);
            pdu.extend(sum);
        } else {
            self.transaction = self.transaction.wrapping_add(1);
            let mut frame = self.transaction.to_be_bytes().to_vec();
            frame.extend([0, 0, 0, pdu.len() as u8]);
            frame.append(&mut pdu);
            pdu = frame;
        }
        link.send(&pdu).map_err(Failure::Lost)?;
        let deadline = Instant::now() + TIMEOUT;
        let mut answer = Vec::new();
        let body = loop {
            let whole = if serial {
                rtu_body(&answer, self.unit)?
            } else {
                tcp_body(&mut answer, self.transaction)
            };
            if let Some(body) = whole {
                break body;
            }
            if !link.receive(&mut answer, deadline).map_err(Failure::Lost)?
                && Instant::now() >= deadline
            {
                return Err(Failure::Silent);
            }
        };
        if body[0] & 0x80 != 0 {
            return Err(Failure::Exception(body[1]));
        }
        let data = &body[2..];
        let count = usize::from(block.count);
        if body[0] != block.function {
            return Err(Failure::Silent);
        }
        if block.function < 3 {
            if data.len() * 8 < count {
                return Err(Failure::Silent);
            }
            return Ok((0..count)
                .map(|i| u16::from(data[i / 8] >> (i % 8) & 1))
                .collect());
        }
        if data.len() != count * 2 {
            return Err(Failure::Silent);
        }
        Ok(data
            .chunks(2)
            .map(|w| u16::from_be_bytes([w[0], w[1]]))
            .collect())
    }

    /// Reads every value once. A value the meter refuses has none, or is an error when `strict`.
    fn read_all(&mut self, values: &[Value], strict: bool) -> Result<Vec<f64>, String> {
        let mut result = vec![f64::NAN; values.len()];
        for block in blocks(values) {
            // Noise on a line takes an answer now and then.
            let answer = match self.read_block(&block) {
                Err(Failure::Silent) => self.read_block(&block),
                other => other,
            };
            match answer {
                Ok(words) => {
                    for (i, at) in &block.parts {
                        let value = &values[*i];
                        result[*i] = value.of(&words[*at..*at + usize::from(value.registers())]);
                    }
                }
                Err(Failure::Exception(code)) if strict => {
                    let names: Vec<&str> = block
                        .parts
                        .iter()
                        .map(|(i, _)| values[*i].channel.name.as_str())
                        .collect();
                    return Err(format("The meter refuses to read {} (Modbus exception {}). Check the kind and the address.", &[&names.join(", "), &code.to_string()]));
                }
                Err(Failure::Exception(_)) => {}
                Err(Failure::Silent) => {
                    return Err(format(
                        "Unit {} does not answer.",
                        &[&self.unit.to_string()],
                    ));
                }
                Err(Failure::Lost(why)) => return Err(why),
            }
        }
        Ok(result)
    }
}

impl Instrument for Modbus {
    fn describe(&mut self, language: &str) -> Description {
        crate::speak(language);
        let mut settings = link::settings(PORT, "8N1");
        settings.extend([
            Setting {
                id: "unit".into(),
                name: tr("Unit address").into(),
                hint: tr("The meter's Modbus address").into(),
                standard: "1".into(),
                kind: SettingKind::Number(0., 255.),
                ..Default::default()
            },
            Setting {
                id: "model".into(),
                name: tr("Meter").into(),
                standard: "own".into(),
                kind: SettingKind::Choice(vec![
                    choice("own", "Any meter: my own list"),
                    choice("sdm630", "Eastron SDM630 (three phases)"),
                    choice("sdm120", "Eastron SDM120, SDM230 (one phase)"),
                ]),
                ..Default::default()
            },
            Setting {
                id: "values".into(),
                name: tr("Values").into(),
                hint: tr("The registers stand in the meter's manual").into(),
                kind: SettingKind::Table(columns()),
                shown_when: when("model", "own"),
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
        let model = text(settings, "model");
        let (name, values) = match model {
            "sdm630" => ("Eastron SDM630", eastron(true)),
            "sdm120" => ("Eastron SDM120", eastron(false)),
            _ => (
                "Modbus",
                own(settings.get("values").map_or("", String::as_str))?,
            ),
        };
        self.unit = text(settings, "unit").parse::<f64>().unwrap_or(1.).round() as u8;
        self.link = Some(Link::open(settings, PORT)?);
        self.read_all(&values, true)?;
        self.values = values;
        let place = if text(settings, "connection") == "serial" {
            "port"
        } else {
            "address"
        };
        Ok(Connected {
            identity: format!(
                "{name}, {}, {}",
                format("unit {}", &[&self.unit.to_string()]),
                text(settings, place)
            ),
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
        let values = self.read_all(&chosen, false);
        let answered = clock.now_s();
        self.chosen = chosen;
        Ok(Some(crate::one_row(asked, answered, values?)))
    }
}
