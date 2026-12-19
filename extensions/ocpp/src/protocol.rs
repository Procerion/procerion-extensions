//! OCPP-J 1.6: the three kinds of message, the meter values, the time and the Basic credentials.
use serde_json::{json, Value};

/// The WebSocket subprotocol of OCPP 1.6 over JSON.
pub const SUBPROTOCOL: &str = "ocpp1.6";

/// One OCPP-J message.
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    /// `[2, id, action, payload]`
    Call {
        id: String,
        action: String,
        payload: Value,
    },
    /// `[3, id, payload]`
    Result { id: String, payload: Value },
    /// `[4, id, code, description, details]`
    Error {
        id: String,
        code: String,
        description: String,
    },
}

impl Message {
    pub fn parse(text: &str) -> Result<Message, String> {
        let value: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
        let list = value.as_array().ok_or("not an array")?;
        let kind = list
            .first()
            .and_then(Value::as_u64)
            .ok_or("no message type")?;
        let id = list
            .get(1)
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && id.len() <= 36)
            .ok_or("no message id")?
            .to_owned();
        let text_at = |i: usize| list.get(i).and_then(Value::as_str).unwrap_or("").to_owned();
        match (kind, list.len()) {
            (2, 4) => Ok(Message::Call {
                id,
                action: text_at(2),
                payload: list[3].clone(),
            }),
            (3, 3) => Ok(Message::Result {
                id,
                payload: list[2].clone(),
            }),
            (4, 4 | 5) => Ok(Message::Error {
                id,
                code: text_at(2),
                description: text_at(3),
            }),
            _ => Err(format!("message type {kind} with {} parts", list.len())),
        }
    }

    pub fn text(&self) -> String {
        match self {
            Message::Call {
                id,
                action,
                payload,
            } => json!([2, id, action, payload]),
            Message::Result { id, payload } => json!([3, id, payload]),
            Message::Error {
                id,
                code,
                description,
            } => json!([4, id, code, description, {}]),
        }
        .to_string()
    }
}

/// What a MeterValues (or a transaction's meter) said.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Readings {
    pub energy_wh: Option<f64>,
    pub power_w: Option<f64>,
    pub current_a: Option<f64>,
    pub voltage_v: Option<f64>,
}

/// The readings of `meterValue` (an array of `{timestamp, sampledValue: [...]}`); the last one
/// of each kind counts. Power without a phase is the total, otherwise the phases are added;
/// current and voltage take the highest phase.
pub fn readings(meter_value: &Value) -> Readings {
    let mut out = Readings::default();
    for entry in meter_value.as_array().into_iter().flatten() {
        let (mut power, mut current, mut voltage) =
            (Phased::default(), Phased::default(), Phased::default());
        for sample in entry
            .get("sampledValue")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let field = |name: &str| sample.get(name).and_then(Value::as_str);
            let Some(value) = field("value").and_then(|v| v.trim().parse::<f64>().ok()) else {
                continue;
            };
            if !value.is_finite() {
                continue;
            }
            let measurand = field("measurand").unwrap_or("Energy.Active.Import.Register");
            let unit = field("unit").unwrap_or("");
            let phase = field("phase");
            let scaled = |base: &str, kilo: &str| match unit {
                u if u == kilo => value * 1000.,
                u if u.is_empty() || u == base => value,
                _ => f64::NAN,
            };
            match measurand {
                "Energy.Active.Import.Register" => {
                    let wh = scaled("Wh", "kWh");
                    if wh.is_finite() && phase.is_none() {
                        out.energy_wh = Some(wh);
                    }
                }
                "Power.Active.Import" => power.add(phase, scaled("W", "kW")),
                "Current.Import" => current.add(phase, scaled("A", "")),
                "Voltage" => voltage.add(phase, scaled("V", "")),
                _ => {}
            }
        }
        if let Some(w) = power.total() {
            out.power_w = Some(w);
        }
        if let Some(a) = current.highest() {
            out.current_a = Some(a);
        }
        if let Some(v) = voltage.highest() {
            out.voltage_v = Some(v);
        }
    }
    out
}

/// The values of one measurand in one sample set.
#[derive(Default)]
struct Phased {
    whole: Option<f64>,
    phases: Vec<f64>,
}

impl Phased {
    fn add(&mut self, phase: Option<&str>, value: f64) {
        if !value.is_finite() {
            return;
        }
        match phase {
            None => self.whole = Some(value),
            // Only the line values (L1, L2, L3, L1-N …), not the neutral or line to line.
            Some("L1" | "L2" | "L3" | "L1-N" | "L2-N" | "L3-N") => self.phases.push(value),
            Some(_) => {}
        }
    }

    fn total(&self) -> Option<f64> {
        self.whole
            .or_else(|| (!self.phases.is_empty()).then(|| self.phases.iter().sum()))
    }

    fn highest(&self) -> Option<f64> {
        self.whole
            .or_else(|| self.phases.iter().copied().reduce(f64::max))
    }
}

/// A number in a payload, also as text.
pub fn number_at(payload: &Value, name: &str) -> Option<f64> {
    match payload.get(name)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// The time as OCPP writes it: `2026-12-13T10:15:00Z`.
pub fn utc_now() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    utc_text(seconds)
}

pub fn utc_text(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// Days since 1970-01-01 as (year, month, day) (Howard Hinnant's algorithm).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// The (user, password) of an `Authorization: Basic …` header.
pub fn basic_credentials(header: &str) -> Option<(String, String)> {
    let encoded = header.trim().strip_prefix("Basic ")?.trim();
    let text = String::from_utf8(base64_decode(encoded)?).ok()?;
    let (user, password) = text.split_once(':')?;
    Some((user.to_owned(), password.to_owned()))
}

pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let value = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let bytes = text.trim_end_matches('=').as_bytes();
    if bytes.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut bits = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            bits |= value(*c)? << (18 - 6 * i);
        }
        let count = chunk.len() - 1;
        out.extend_from_slice(&bits.to_be_bytes()[1..1 + count]);
    }
    Some(out)
}

pub fn base64_encode(bytes: &[u8]) -> String {
    const CHARS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let bits = chunk
            .iter()
            .enumerate()
            .fold(0u32, |b, (i, c)| b | (u32::from(*c) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(CHARS[(bits >> (18 - 6 * i) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Two texts compared in time independent of where they differ.
pub fn same_secret(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut differ = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        differ |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    differ == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_read_and_written() {
        let call =
            Message::parse(r#"[2,"19223201","BootNotification",{"chargePointVendor":"Vestel"}]"#)
                .unwrap();
        assert_eq!(
            call,
            Message::Call {
                id: "19223201".into(),
                action: "BootNotification".into(),
                payload: json!({"chargePointVendor": "Vestel"})
            }
        );
        assert_eq!(Message::parse(&call.text()).unwrap(), call);
        let error = Message::parse(r#"[4,"a","NotImplemented","no",{}]"#).unwrap();
        assert!(matches!(error, Message::Error { ref code, .. } if code == "NotImplemented"));
        assert!(Message::parse(r#"[2,"a","X"]"#).is_err());
        assert!(Message::parse("{}").is_err());
    }

    #[test]
    fn meter_values_give_energy_power_current_and_voltage() {
        let values = json!([{
            "timestamp": "2026-12-13T10:00:00Z",
            "sampledValue": [
                {"value": "12.5", "measurand": "Energy.Active.Import.Register", "unit": "kWh"},
                {"value": "2300", "measurand": "Power.Active.Import", "unit": "W", "phase": "L1"},
                {"value": "2400", "measurand": "Power.Active.Import", "unit": "W", "phase": "L2"},
                {"value": "10.1", "measurand": "Current.Import", "unit": "A", "phase": "L1"},
                {"value": "10.4", "measurand": "Current.Import", "unit": "A", "phase": "L2"},
                {"value": "0.2", "measurand": "Current.Import", "unit": "A", "phase": "N"},
                {"value": "231", "measurand": "Voltage", "unit": "V", "phase": "L1-N"},
                {"value": "400", "measurand": "Voltage", "unit": "V", "phase": "L1-L2"}
            ]
        }]);
        let r = readings(&values);
        assert_eq!(r.energy_wh, Some(12_500.));
        assert_eq!(r.power_w, Some(4700.));
        assert_eq!(r.current_a, Some(10.4));
        assert_eq!(r.voltage_v, Some(231.));
        // Without measurand and unit: the energy register in Wh.
        let plain = readings(&json!([{"sampledValue": [{"value": "1000"}]}]));
        assert_eq!(plain.energy_wh, Some(1000.));
        assert_eq!(plain.power_w, None);
        let total = readings(&json!([{"sampledValue": [
            {"value": "7.2", "measurand": "Power.Active.Import", "unit": "kW"},
            {"value": "3.6", "measurand": "Power.Active.Import", "unit": "kW", "phase": "L1"}
        ]}]));
        assert_eq!(total.power_w, Some(7200.));
    }

    #[test]
    fn the_time_and_the_credentials() {
        assert_eq!(utc_text(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_text(1_797_156_900), "2026-12-13T10:15:00Z");
        assert_eq!(utc_text(951_782_400), "2000-02-29T00:00:00Z");
        let header = format!("Basic {}", base64_encode(b"CP-1:hemmelig pass"));
        assert_eq!(
            basic_credentials(&header),
            Some(("CP-1".into(), "hemmelig pass".into()))
        );
        for text in ["", "a", "ab", "abc", "abcd", "abcde"] {
            assert_eq!(
                base64_decode(&base64_encode(text.as_bytes())).unwrap(),
                text.as_bytes()
            );
        }
        assert!(basic_credentials("Bearer x").is_none());
        assert!(same_secret("abc", "abc"));
        assert!(!same_secret("abc", "abd"));
        assert!(!same_secret("abc", "abcd"));
    }
}
