//! The way to an instrument: TCP or a serial port, with the settings both kinds share, and the
//! moments at which a value is asked for.
use plc_runtime_client::instrument::{Choice, Clock, Setting, SettingKind, ShownWhen};
use crate::visa::Session;
use procerion_i18n::{format, tr};
use procerion_serial::{Line, Parity, SerialPort};
use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

pub type Settings = BTreeMap<String, String>;

pub fn text<'a>(settings: &'a Settings, id: &str) -> &'a str {
    settings.get(id).map_or("", |v| v.trim())
}

pub fn choice(value: &str, name: &str) -> Choice {
    Choice {
        value: value.into(),
        name: tr(name).into(),
    }
}

/// A choice whose name is the same in every language.
pub fn plain(value: &str) -> Choice {
    Choice {
        value: value.into(),
        name: value.into(),
    }
}

pub fn when(setting: &str, value: &str) -> Option<ShownWhen> {
    Some(ShownWhen {
        setting: setting.into(),
        values: vec![value.into()],
    })
}

/// How to reach it; `framing` is what most such instruments use on a serial port.
pub fn settings(default_port: u16, framing: &str) -> Vec<Setting> {
    vec![
        Setting {
            id: "connection".into(),
            name: tr("Connection").into(),
            standard: "tcp".into(),
            kind: SettingKind::Choice(vec![
                choice("tcp", "Network"),
                choice("serial", "Serial port or USB adapter"),
            ]),
            ..Default::default()
        },
        Setting {
            id: "address".into(),
            name: tr("Address").into(),
            hint: format(
                "192.168.10.20, or with a port other than {}: 192.168.10.20:4000",
                &[&default_port.to_string()],
            ),
            shown_when: when("connection", "tcp"),
            ..Default::default()
        },
        Setting {
            id: "port".into(),
            name: tr("Port").into(),
            hint: tr("COM3 on Windows, /dev/ttyUSB0 on Linux").into(),
            shown_when: when("connection", "serial"),
            ..Default::default()
        },
        Setting {
            id: "baud".into(),
            name: tr("Baud rate").into(),
            standard: "9600".into(),
            kind: SettingKind::Choice(
                [
                    "1200", "2400", "4800", "9600", "19200", "38400", "57600", "115200",
                ]
                .map(plain)
                .into(),
            ),
            shown_when: when("connection", "serial"),
            ..Default::default()
        },
        Setting {
            id: "framing".into(),
            name: tr("Data, parity, stop").into(),
            standard: framing.into(),
            kind: SettingKind::Choice(["8N1", "8N2", "8E1", "8O1"].map(plain).into()),
            shown_when: when("connection", "serial"),
            ..Default::default()
        },
    ]
}

/// The instrument's address with its port.
fn address(text: &str, default_port: u16) -> String {
    match text.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') && port.parse::<u16>().is_ok() => text.into(),
        _ => format!("{}:{default_port}", text.trim_end_matches(':')),
    }
}

/// An instrument on USB or GPIB is reached through VISA.
pub fn with_visa(mut settings: Vec<Setting>) -> Vec<Setting> {
    if let Some(SettingKind::Choice(choices)) = settings.first_mut().map(|s| &mut s.kind) {
        choices.push(choice("visa", "USB or GPIB (VISA)"));
    }
    settings.push(Setting {
        id: "resource".into(),
        name: tr("VISA address").into(),
        hint: tr("Empty: the instrument that is found, such as USB0::…::INSTR").into(),
        shown_when: when("connection", "visa"),
        ..Default::default()
    });
    settings
}

pub enum Link {
    Visa(Session),
    Tcp(TcpStream),
    Serial(SerialPort, Duration),
}

impl Link {
    pub fn open(settings: &Settings, default_port: u16) -> Result<Self, String> {
        if text(settings, "connection") == "visa" {
            return Session::open(text(settings, "resource")).map(Link::Visa);
        }
        if text(settings, "connection") == "serial" {
            let port = text(settings, "port");
            if port.is_empty() {
                return Err(tr("Fill in the serial port.").into());
            }
            let framing = text(settings, "framing").as_bytes();
            let baud = text(settings, "baud").parse().unwrap_or(9600);
            let line = Line {
                baud,
                parity: match framing.get(1) {
                    Some(b'E') => Parity::Even,
                    Some(b'O') => Parity::Odd,
                    _ => Parity::None,
                },
                stop_bits: if framing.get(2) == Some(&b'2') { 2 } else { 1 },
                held: true,
            };
            let opened = SerialPort::open(port, &line)
                .map_err(|e| format("The port {} did not open: {}", &[port, &e.to_string()]))?;
            // 3.5 characters of 11 bits, at least 1.75 ms.
            let silence = Duration::from_micros((38_500_000 / u64::from(baud)).max(1750));
            return Ok(Link::Serial(opened, silence));
        }
        let given = text(settings, "address");
        if given.is_empty() {
            return Err(tr("Fill in the instrument's address.").into());
        }
        let address = address(given, default_port);
        let failed =
            |e: std::io::Error| format("No contact with {}: {}", &[&address, &e.to_string()]);
        let mut last = std::io::Error::from(ErrorKind::NotFound);
        for target in address.to_socket_addrs().map_err(failed)?.take(3) {
            match TcpStream::connect_timeout(&target, Duration::from_secs(3)) {
                Ok(stream) => {
                    let _ = stream.set_nodelay(true);
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
                    return Ok(Link::Tcp(stream));
                }
                Err(error) => last = error,
            }
        }
        Err(failed(last))
    }

    pub fn is_serial(&self) -> bool {
        matches!(self, Link::Serial(..))
    }

    /// Sends a whole question; what came late from an earlier one on a serial port is dropped.
    pub fn send(&mut self, bytes: &[u8]) -> Result<(), String> {
        match self {
            Link::Visa(session) => return session.send(bytes).map_err(lost),
            Link::Tcp(stream) => stream.write_all(bytes),
            Link::Serial(port, silence) => {
                std::thread::sleep(*silence);
                port.discard_input();
                port.send(bytes)
            }
        }
        .map_err(lost)
    }

    /// Adds what has come to `answer`, waiting until `deadline`; false when nothing came.
    pub fn receive(&mut self, answer: &mut Vec<u8>, deadline: Instant) -> Result<bool, String> {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(false);
        }
        let mut buffer = [0; 4096];
        let count = match self {
            Link::Visa(session) => return Ok(session.receive(answer, left).map_err(lost)? > 0),
            Link::Tcp(stream) => {
                stream.set_read_timeout(Some(left)).map_err(lost)?;
                match stream.read(&mut buffer) {
                    Ok(0) => return Err(tr("The instrument closed the connection.").into()),
                    Ok(count) => count,
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                        ) =>
                    {
                        0
                    }
                    Err(e) => return Err(lost(e)),
                }
            }
            Link::Serial(port, _) => port.receive(&mut buffer, left).map_err(lost)?,
        };
        answer.extend_from_slice(&buffer[..count]);
        Ok(count > 0)
    }
}

fn lost(error: impl std::fmt::Display) -> String {
    format(
        "The contact with the instrument was lost: {}",
        &[&error.to_string()],
    )
}

/// When the next question is due.
#[derive(Default)]
pub struct Pace {
    period: f64,
    next: f64,
}

impl Pace {
    pub fn begin(period: f64, clock: &Clock) -> Self {
        Self {
            period,
            next: clock.now_s(),
        }
    }

    /// Waits a tenth of a second at most; whether it is time. An instrument that is slower than
    /// the period is asked again at once, and what was missed is not made up for.
    pub fn due(&mut self, clock: &Clock) -> bool {
        if !clock.sleep_until(self.next, Duration::from_millis(100)) {
            return false;
        }
        self.next = (self.next + self.period).max(clock.now_s());
        true
    }
}

/// A name in the scope from what the user wrote: `Tilluft °C` is `Tilluft_C`. Unlike the `taken`.
pub fn identifier(name: &str, taken: &[String]) -> String {
    let mut id = String::new();
    for c in name.trim().chars() {
        match c {
            'æ' | 'ä' => id.push_str("ae"),
            'Æ' | 'Ä' => id.push_str("Ae"),
            'ø' | 'ö' => id.push_str("oe"),
            'Ø' | 'Ö' => id.push_str("Oe"),
            'å' => id.push_str("aa"),
            'Å' => id.push_str("Aa"),
            'ü' => id.push_str("ue"),
            'é' | 'è' | 'ê' => id.push('e'),
            c if c.is_ascii_alphanumeric() => id.push(c),
            _ if !id.is_empty() && !id.ends_with('_') => id.push('_'),
            _ => {}
        }
    }
    let id: String = id.trim_end_matches('_').chars().take(40).collect();
    let id = if id.is_empty() { "Value".into() } else { id };
    let free = |id: &String| !taken.iter().any(|t| t.eq_ignore_ascii_case(id));
    if free(&id) {
        return id;
    }
    (2..).map(|n| format!("{id}_{n}")).find(free).unwrap_or(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_gets_its_port_and_a_name_its_identifier() {
        assert_eq!(address("192.168.10.20", 5025), "192.168.10.20:5025");
        assert_eq!(address("192.168.10.20:4000", 5025), "192.168.10.20:4000");
        assert_eq!(address("meter.local", 502), "meter.local:502");
        assert_eq!(identifier("Tilluft °C", &[]), "Tilluft_C");
        assert_eq!(identifier("Trykk før vifte", &[]), "Trykk_foer_vifte");
        assert_eq!(identifier("  ", &["Value".into()]), "Value_2");
        assert_eq!(identifier("effekt", &["Effekt".into()]), "effekt_2");
    }

    #[test]
    fn a_slow_answer_is_not_made_up_for() {
        let clock = Clock::default();
        let mut pace = Pace::begin(0.02, &clock);
        assert!(pace.due(&clock));
        std::thread::sleep(Duration::from_millis(70));
        // One that was missed, and then the period again.
        assert!(pace.due(&clock));
        let before = clock.now_s();
        assert!(pace.due(&clock));
        assert!(clock.now_s() - before < 0.06);
    }
}
