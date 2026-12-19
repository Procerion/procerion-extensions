//! Apple Home on the PLC: the service of the extension `org.procerion.homekit` (Studio
//! 0.999.298). The runtime starts it beside itself (plugin API v1.44,
//! `plc_runtime_client::service`). It is a HomeKit bridge on the local network: it announces
//! itself by multicast DNS (`_hap._tcp`), lets the Home app pair with the setup code, and shows
//! each configured accessory (a switch, a light, a sensor, a thermostat, a blind …) with the
//! values of the program's variables; what the Home app sets is written into the program.
//!
//! The HomeKit Accessory Protocol over IP: Pair Setup with SRP-6a ([`srp`]), Pair Verify with
//! X25519 and Ed25519, sessions encrypted with ChaCha20-Poly1305 ([`crypto`]), the pairing
//! messages in TLV8 ([`tlv`]), the accessories and characteristics as JSON over HTTP/1.1
//! ([`database`], [`server`]). The bridge is not certified by Apple (MFi): the Home app says
//! so when it is added, which is meant for one's own use.
use serde::{Deserialize, Serialize};

pub mod crypto;
pub mod database;
pub mod server;
pub mod setup;
pub mod srp;
pub mod store;
#[cfg(test)]
mod tests;
pub mod tlv;

/// The texts of the setup and its tool, for `procerion_i18n::install`.
pub const CATALOG: &str = include_str!("translations.tsv");

/// The extension's id, as Studio and the runtime name it.
pub const EXTENSION: &str = "org.procerion.homekit";
pub const FORMAT: u32 = 1;
/// The port the bridge listens on, unless the setup says otherwise.
pub const DEFAULT_PORT: u16 = 51826;
/// A bridge shows at most 150 accessories, itself one of them.
pub const MAX_ACCESSORIES: usize = 149;
/// The Home app's category of a bridge.
pub const BRIDGE: u8 = 2;

fn default_port() -> u16 {
    DEFAULT_PORT
}

fn default_interval() -> u32 {
    500
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

fn not(value: &bool) -> bool {
    !*value
}

/// A variable of the program, with its type.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub path: String,
    #[serde(rename = "type")]
    pub kind: String,
}

/// What an accessory is in the Home app.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Switch,
    Outlet,
    Light,
    Fan,
    Temperature,
    Humidity,
    LightLevel,
    Contact,
    Motion,
    Leak,
    Thermostat,
    Blind,
}

impl Kind {
    pub const ALL: [Kind; 12] = [
        Kind::Switch,
        Kind::Outlet,
        Kind::Light,
        Kind::Fan,
        Kind::Temperature,
        Kind::Humidity,
        Kind::LightLevel,
        Kind::Contact,
        Kind::Motion,
        Kind::Leak,
        Kind::Thermostat,
        Kind::Blind,
    ];

    /// Whether its main value is a BOOL (otherwise a number).
    pub fn on_off(self) -> bool {
        matches!(
            self,
            Kind::Switch
                | Kind::Outlet
                | Kind::Light
                | Kind::Fan
                | Kind::Contact
                | Kind::Motion
                | Kind::Leak
        )
    }

    /// Whether the Home app sets its main value.
    pub fn sets_value(self) -> bool {
        matches!(self, Kind::Switch | Kind::Outlet | Kind::Light | Kind::Fan)
    }

    /// Its name in English (the model the Home app shows).
    pub fn model(self) -> &'static str {
        match self {
            Kind::Switch => "Switch",
            Kind::Outlet => "Outlet",
            Kind::Light => "Light",
            Kind::Fan => "Fan",
            Kind::Temperature => "Temperature sensor",
            Kind::Humidity => "Humidity sensor",
            Kind::LightLevel => "Light sensor",
            Kind::Contact => "Contact sensor",
            Kind::Motion => "Motion sensor",
            Kind::Leak => "Leak sensor",
            Kind::Thermostat => "Thermostat",
            Kind::Blind => "Window covering",
        }
    }
}

/// One accessory of the bridge.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Accessory {
    /// Stable while the accessory lives: the Home app knows it by this (letters, digits, `-`,
    /// `_`).
    pub id: String,
    pub name: String,
    pub kind: Kind,
    /// The main value: on/off, the measurement, the room temperature, the blind's position.
    pub value: Point,
    /// A light's brightness, 0–100 %.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brightness: Option<Point>,
    /// A thermostat's setpoint, a blind's wanted position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Point>,
    /// A thermostat: whether it heats now (BOOL).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heating: Option<Point>,
    /// A thermostat: on/off, set by the Home app (BOOL).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable: Option<Point>,
    /// A contact sensor: TRUE means closed (otherwise TRUE means open).
    #[serde(default, skip_serializing_if = "not")]
    pub invert: bool,
    /// A thermostat's setpoint range (°C); none: 10–38.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
}

impl Accessory {
    /// Its variables, each with whether the Home app writes it.
    pub fn points(&self) -> Vec<(&Point, bool)> {
        let mut out = vec![(&self.value, self.kind.sets_value())];
        if self.kind == Kind::Light {
            out.extend(self.brightness.iter().map(|p| (p, true)));
        }
        if matches!(self.kind, Kind::Thermostat | Kind::Blind) {
            out.extend(self.target.iter().map(|p| (p, true)));
        }
        if self.kind == Kind::Thermostat {
            out.extend(self.heating.iter().map(|p| (p, false)));
            out.extend(self.enable.iter().map(|p| (p, true)));
        }
        out
    }

    /// The setpoint range of a thermostat.
    pub fn range(&self) -> (f64, f64) {
        (self.min.unwrap_or(10.), self.max.unwrap_or(38.))
    }

    fn check(&self) -> Result<(), String> {
        let what = format!("{} ({})", self.name.trim(), self.id);
        if self.id.is_empty()
            || self.id.len() > 64
            || !self
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(format!(
                "the accessory id {:?}: letters, digits, '-' and '_'",
                self.id
            ));
        }
        if self.name.trim().is_empty() || self.name.chars().count() > 64 {
            return Err(format!("{what}: a name of 1–64 characters"));
        }
        let boolean = |point: &Point, role: &str| {
            if point.kind != "BOOL" {
                Err(format!("{what}: {role} must be a BOOL, not {}", point.kind))
            } else {
                Ok(())
            }
        };
        let numeric = |point: &Point, role: &str| {
            if number(&point.kind) {
                Ok(())
            } else {
                Err(format!(
                    "{what}: {role} must be a number, not {}",
                    point.kind
                ))
            }
        };
        for (point, _) in self.points() {
            if point.path.trim().is_empty() {
                return Err(format!("{what}: a variable is missing"));
            }
        }
        if self.kind.on_off() {
            boolean(&self.value, "the value")?;
        } else {
            numeric(&self.value, "the value")?;
        }
        if let (Kind::Light, Some(point)) = (self.kind, &self.brightness) {
            numeric(point, "the brightness")?;
        }
        if matches!(self.kind, Kind::Thermostat | Kind::Blind) {
            match &self.target {
                Some(point) => numeric(point, "the target")?,
                None => return Err(format!("{what}: the target is missing")),
            }
        }
        if self.kind == Kind::Thermostat {
            if let Some(point) = &self.heating {
                boolean(point, "heating")?;
            }
            if let Some(point) = &self.enable {
                boolean(point, "on/off")?;
            }
            let (low, high) = self.range();
            if !(low.is_finite() && high.is_finite() && low < high && low >= -50. && high <= 100.) {
                return Err(format!("{what}: the setpoint range {low}–{high} °C"));
            }
        }
        Ok(())
    }
}

/// `config` of the service in the program package's `services.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub format: u32,
    /// The bridge's name in the Home app.
    pub name: String,
    /// The code the Home app asks for when it pairs: `123-45-678`.
    pub setup_code: String,
    /// Four letters or digits of the setup payload (the QR code); empty: none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub setup_id: String,
    #[serde(default = "default_port")]
    pub port: u16,
    /// How often the values are looked at for the Home app (100–10000 ms).
    #[serde(default = "default_interval")]
    pub interval_ms: u32,
    /// Raised by the setup tool to forget every pairing: the service forgets them when this is
    /// higher than the last it saw.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub forget: u32,
    pub accessories: Vec<Accessory>,
}

impl Config {
    pub fn check(&self) -> Result<(), String> {
        if self.format != FORMAT {
            return Err(format!(
                "format {} (this service reads format {FORMAT})",
                self.format
            ));
        }
        if self.name.trim().is_empty() || self.name.chars().count() > 64 {
            return Err("the bridge's name: 1–64 characters".into());
        }
        if !valid_code(&self.setup_code) {
            return Err("the setup code: eight digits as 123-45-678, not a simple row".into());
        }
        if !self.setup_id.is_empty() && !valid_setup_id(&self.setup_id) {
            return Err("the setup id: four capital letters or digits".into());
        }
        if self.port == 0 {
            return Err("the port: 1–65535".into());
        }
        if !(100..=10_000).contains(&self.interval_ms) {
            return Err("the interval: 100–10000 ms".into());
        }
        if self.accessories.len() > MAX_ACCESSORIES {
            return Err(format!("at most {MAX_ACCESSORIES} accessories"));
        }
        for (i, accessory) in self.accessories.iter().enumerate() {
            accessory.check()?;
            if self.accessories[..i].iter().any(|a| a.id == accessory.id) {
                return Err(format!("the accessory id {} is used twice", accessory.id));
            }
        }
        Ok(())
    }

    /// The variables the service reads, and those the Home app may set, for `services.json`.
    pub fn uses(&self) -> (Vec<String>, Vec<String>) {
        let (mut reads, mut writes) = (Vec::<String>::new(), Vec::<String>::new());
        for accessory in &self.accessories {
            for (point, written) in accessory.points() {
                let list = if written { &mut writes } else { &mut reads };
                if !list.iter().any(|p| p.eq_ignore_ascii_case(&point.path)) {
                    list.push(point.path.clone());
                }
            }
        }
        reads.retain(|r| !writes.iter().any(|w| w.eq_ignore_ascii_case(r)));
        (reads, writes)
    }
}

/// Whether `kind` is a number the Home app can show.
pub fn number(kind: &str) -> bool {
    matches!(
        kind,
        "SINT"
            | "INT"
            | "DINT"
            | "LINT"
            | "USINT"
            | "UINT"
            | "UDINT"
            | "ULINT"
            | "BYTE"
            | "WORD"
            | "DWORD"
            | "REAL"
            | "LREAL"
    )
}

/// `123-45-678`, and not one of the codes HomeKit refuses (a digit repeated, 123-45-678,
/// 876-54-321).
pub fn valid_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    let shaped = bytes.len() == 10
        && bytes.iter().enumerate().all(|(i, b)| {
            if i == 3 || i == 6 {
                *b == b'-'
            } else {
                b.is_ascii_digit()
            }
        });
    if !shaped {
        return false;
    }
    let digits: Vec<u8> = bytes.iter().copied().filter(u8::is_ascii_digit).collect();
    let same = digits.iter().all(|d| *d == digits[0]);
    !same && code != "123-45-678" && code != "876-54-321"
}

/// Four characters of 0–9 and A–Z.
pub fn valid_setup_id(id: &str) -> bool {
    id.len() == 4
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
}

/// A new setup code that HomeKit takes.
pub fn new_code() -> String {
    loop {
        let bytes = crypto::random::<8>();
        let digits: String = bytes.iter().map(|b| char::from(b'0' + b % 10)).collect();
        let code = format!("{}-{}-{}", &digits[..3], &digits[3..5], &digits[5..]);
        if valid_code(&code) {
            return code;
        }
    }
}

/// A new setup id.
pub fn new_setup_id() -> String {
    const CHARS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    crypto::random::<4>()
        .iter()
        .map(|b| char::from(CHARS[*b as usize % CHARS.len()]))
        .collect()
}

/// The setup payload the Home app reads from a QR code: `X-HM://` and nine base-36 digits
/// (the code, the category and «over IP») and the setup id.
pub fn setup_uri(code: &str, setup_id: &str, category: u8) -> Option<String> {
    if !valid_code(code) || !valid_setup_id(setup_id) {
        return None;
    }
    let digits: u64 = code.replace('-', "").parse().ok()?;
    let value = digits | (1 << 28) | ((category as u64) << 31);
    let mut text = String::new();
    let mut rest = value;
    while rest > 0 {
        let digit = (rest % 36) as u32;
        text.insert(0, char::from_digit(digit, 36)?.to_ascii_uppercase());
        rest /= 36;
    }
    Some(format!("X-HM://{text:0>9}{setup_id}"))
}

/// Standard base64 with padding.
pub fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(TABLE[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Bytes as lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Hex as bytes.
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}
