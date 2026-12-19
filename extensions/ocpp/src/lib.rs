//! An OCPP 1.6J central system on the PLC: the service of the extension `org.procerion.ocpp`
//! (Studio 0.999.314). The runtime starts it beside itself (plugin API v1.44,
//! `plc_runtime_client::service`).
//!
//! EV chargers connect to it over WebSocket (`ws://<plc>:<port>/<any path>/<charge point id>`,
//! subprotocol `ocpp1.6`, optionally with the charge point's password as HTTP Basic, OCPP
//! security profile 1). The service answers what a charger sends (BootNotification, Heartbeat,
//! StatusNotification, Authorize, Start-/StopTransaction, MeterValues …) and gives the program
//! each charger's state, meter values and session; what the program sets goes to the charger as
//! a charging profile (the current limit in amperes), RemoteStartTransaction and
//! RemoteStopTransaction ([`server`], [`protocol`]).
use plc_runtime_client::IecValue;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub mod protocol;
pub mod server;
pub mod setup;
#[cfg(test)]
mod tests;

/// The texts of the setup and its tool, for `procerion_i18n::install`.
pub const CATALOG: &str = include_str!("translations.tsv");

/// The extension's id, as Studio and the runtime name it.
pub const EXTENSION: &str = "org.procerion.ocpp";
pub const FORMAT: u32 = 1;
/// The port the central system listens on, unless the setup says otherwise.
pub const DEFAULT_PORT: u16 = 8887;
pub const MAX_CHARGE_POINTS: usize = 32;
pub const MAX_ID_TAGS: usize = 256;
/// The id tag of a remote start when the charge point names none.
pub const DEFAULT_ID_TAG: &str = "PROCERION";

fn default_port() -> u16 {
    DEFAULT_PORT
}

fn default_interval() -> u32 {
    500
}

fn default_heartbeat() -> u32 {
    300
}

fn default_meter_interval() -> u32 {
    10
}

fn default_aligned() -> u32 {
    60
}

fn default_connector() -> u32 {
    1
}

fn yes() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

/// A variable of the program, with its type.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub path: String,
    #[serde(rename = "type")]
    pub kind: String,
}

/// What a variable of a charge point is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The program's current limit in A (below 6 A: pause).
    Limit,
    /// A rising edge starts charging (RemoteStartTransaction).
    Start,
    /// A rising edge stops charging (RemoteStopTransaction).
    Stop,
    /// TRUE while the charger is connected to the central system.
    Online,
    /// The connector's state, [`Status::code`]; −1 without a connection.
    Status,
    /// TRUE while a car is plugged in.
    Plugged,
    /// TRUE while it charges.
    Charging,
    /// The power in kW.
    Power,
    /// The meter in kWh.
    Energy,
    /// The energy of the session in kWh.
    Session,
    /// The highest phase current in A.
    Current,
    /// The voltage in V.
    Voltage,
    /// The id of the running transaction; 0 without one.
    Transaction,
    /// The id tag of the last session or authorization.
    Tag,
    /// The connector's error code (`NoError` …).
    Error,
    /// Whether the charger took the last charging profile.
    Accepted,
}

/// The kind of value a role takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Bool,
    Number,
    Integer,
    Text,
}

impl Role {
    pub const ALL: [Role; 16] = [
        Role::Limit,
        Role::Start,
        Role::Stop,
        Role::Online,
        Role::Status,
        Role::Plugged,
        Role::Charging,
        Role::Power,
        Role::Energy,
        Role::Session,
        Role::Current,
        Role::Voltage,
        Role::Transaction,
        Role::Tag,
        Role::Error,
        Role::Accepted,
    ];

    /// Whether the program sets it (otherwise the service writes it).
    pub fn set_by_program(self) -> bool {
        matches!(self, Role::Limit | Role::Start | Role::Stop)
    }

    pub fn shape(self) -> Shape {
        match self {
            Role::Start
            | Role::Stop
            | Role::Online
            | Role::Plugged
            | Role::Charging
            | Role::Accepted => Shape::Bool,
            Role::Limit
            | Role::Power
            | Role::Energy
            | Role::Session
            | Role::Current
            | Role::Voltage => Shape::Number,
            Role::Status | Role::Transaction => Shape::Integer,
            Role::Tag | Role::Error => Shape::Text,
        }
    }

    /// The end of the variable's standard name and its type.
    pub fn standard(self) -> (&'static str, &'static str) {
        match self {
            Role::Limit => ("LimitA", "REAL"),
            Role::Start => ("Start", "BOOL"),
            Role::Stop => ("Stop", "BOOL"),
            Role::Online => ("Online", "BOOL"),
            Role::Status => ("Status", "INT"),
            Role::Plugged => ("CarConnected", "BOOL"),
            Role::Charging => ("Charging", "BOOL"),
            Role::Power => ("PowerKW", "REAL"),
            Role::Energy => ("MeterKWh", "LREAL"),
            Role::Session => ("SessionKWh", "REAL"),
            Role::Current => ("CurrentA", "REAL"),
            Role::Voltage => ("VoltageV", "REAL"),
            Role::Transaction => ("Transaction", "DINT"),
            Role::Tag => ("IdTag", "STRING"),
            Role::Error => ("Error", "STRING"),
            Role::Accepted => ("LimitAccepted", "BOOL"),
        }
    }

    /// Whether a variable of `kind` suits the role.
    pub fn fits(self, kind: &str) -> bool {
        let kind = kind.trim().to_ascii_uppercase();
        match self.shape() {
            Shape::Bool => kind == "BOOL",
            Shape::Number => number(&kind),
            Shape::Integer => integer(&kind),
            Shape::Text => text(&kind),
        }
    }
}

/// The state of a connector as OCPP 1.6 names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Available,
    Preparing,
    Charging,
    SuspendedEvse,
    SuspendedEv,
    Finishing,
    Reserved,
    Unavailable,
    Faulted,
}

impl Status {
    pub const ALL: [Status; 9] = [
        Status::Available,
        Status::Preparing,
        Status::Charging,
        Status::SuspendedEvse,
        Status::SuspendedEv,
        Status::Finishing,
        Status::Reserved,
        Status::Unavailable,
        Status::Faulted,
    ];

    pub fn parse(text: &str) -> Option<Status> {
        Status::ALL.into_iter().find(|s| s.name() == text)
    }

    pub fn name(self) -> &'static str {
        match self {
            Status::Available => "Available",
            Status::Preparing => "Preparing",
            Status::Charging => "Charging",
            Status::SuspendedEvse => "SuspendedEVSE",
            Status::SuspendedEv => "SuspendedEV",
            Status::Finishing => "Finishing",
            Status::Reserved => "Reserved",
            Status::Unavailable => "Unavailable",
            Status::Faulted => "Faulted",
        }
    }

    /// The number the program sees: 0 Available … 8 Faulted.
    pub fn code(self) -> i16 {
        Status::ALL.iter().position(|s| *s == self).unwrap_or(0) as i16
    }

    /// Whether a car is plugged in.
    pub fn plugged(self) -> bool {
        matches!(
            self,
            Status::Preparing
                | Status::Charging
                | Status::SuspendedEvse
                | Status::SuspendedEv
                | Status::Finishing
        )
    }
}

/// One charger (charge point) and its connector.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChargePoint {
    /// The charge point's identity: the last part of the address it connects to.
    pub id: String,
    pub name: String,
    #[serde(default = "default_connector")]
    pub connector: u32,
    /// The id tag of a remote start; empty: [`DEFAULT_ID_TAG`].
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id_tag: String,
    /// The program's variables, by what they are for.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub points: BTreeMap<Role, Point>,
}

impl ChargePoint {
    /// The id tag of a remote start.
    pub fn remote_tag(&self) -> &str {
        match self.id_tag.trim() {
            "" => DEFAULT_ID_TAG,
            tag => tag,
        }
    }

    fn check(&self) -> Result<(), String> {
        if !valid_id(&self.id) {
            return Err(format!(
                "the charge point id {:?}: 1–48 letters, digits, '-', '_', '.' or ':'",
                self.id
            ));
        }
        let what = format!("{} ({})", self.name.trim(), self.id);
        if self.name.trim().is_empty() || self.name.chars().count() > 64 {
            return Err(format!("{what}: a name of 1–64 characters"));
        }
        if !(1..=8).contains(&self.connector) {
            return Err(format!("{what}: the connector 1–8"));
        }
        if !valid_tag(self.remote_tag()) {
            return Err(format!("{what}: the id tag: 1–20 printable characters"));
        }
        for (role, point) in &self.points {
            if point.path.trim().is_empty() {
                return Err(format!("{what}: {role:?}: the variable is missing"));
            }
            if !role.fits(&point.kind) {
                return Err(format!(
                    "{what}: {role:?} cannot be a {}",
                    point.kind.trim()
                ));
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
    /// The address to listen on; empty: every address of the PLC.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    /// The name of the PLC's secret with the chargers' password (OCPP security profile 1);
    /// empty: a charger connects without one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub password_secret: String,
    /// How often a charger sends a heartbeat (10–86400 s).
    #[serde(default = "default_heartbeat")]
    pub heartbeat_s: u32,
    /// The meter value interval the chargers are given (1–3600 s); 0: left as it is.
    #[serde(default = "default_meter_interval")]
    pub meter_interval_s: u32,
    /// How often a charger sends its meter and voltage also without a car (clock-aligned
    /// meter values, 1–86400 s); 0: left as it is.
    #[serde(default = "default_aligned")]
    pub aligned_s: u32,
    /// How often the program's values are looked at (100–10000 ms).
    #[serde(default = "default_interval")]
    pub interval_ms: u32,
    /// Every id tag may charge; otherwise only those in `id_tags`.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub accept_all: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub id_tags: Vec<String>,
    pub charge_points: Vec<ChargePoint>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            format: FORMAT,
            host: String::new(),
            port: DEFAULT_PORT,
            password_secret: String::new(),
            heartbeat_s: default_heartbeat(),
            meter_interval_s: default_meter_interval(),
            aligned_s: default_aligned(),
            interval_ms: default_interval(),
            accept_all: true,
            id_tags: Vec::new(),
            charge_points: Vec::new(),
        }
    }
}

impl Config {
    pub fn check(&self) -> Result<(), String> {
        if self.format != FORMAT {
            return Err(format!(
                "format {} (this service reads format {FORMAT})",
                self.format
            ));
        }
        if self.port == 0 {
            return Err("the port: 1–65535".into());
        }
        self.listen()?;
        if !self.password_secret.is_empty() && !valid_secret_name(&self.password_secret) {
            return Err("the password's secret: letters, digits and '_'".into());
        }
        if !(10..=86_400).contains(&self.heartbeat_s) {
            return Err("the heartbeat: 10–86400 s".into());
        }
        if self.meter_interval_s > 3600 {
            return Err("the meter value interval: 0–3600 s".into());
        }
        if self.aligned_s > 86_400 {
            return Err("the clock-aligned meter interval: 0–86400 s".into());
        }
        if !(100..=10_000).contains(&self.interval_ms) {
            return Err("the interval: 100–10000 ms".into());
        }
        if self.id_tags.len() > MAX_ID_TAGS {
            return Err(format!("at most {MAX_ID_TAGS} id tags"));
        }
        if let Some(tag) = self.id_tags.iter().find(|t| !valid_tag(t)) {
            return Err(format!("the id tag {tag:?}: 1–20 printable characters"));
        }
        if self.charge_points.len() > MAX_CHARGE_POINTS {
            return Err(format!("at most {MAX_CHARGE_POINTS} chargers"));
        }
        for (i, point) in self.charge_points.iter().enumerate() {
            point.check()?;
            if self.charge_points[..i]
                .iter()
                .any(|p| p.id.eq_ignore_ascii_case(&point.id))
            {
                return Err(format!("the charge point id {} is used twice", point.id));
            }
        }
        Ok(())
    }

    /// The variables the service reads, and those it writes, for `services.json`.
    pub fn uses(&self) -> (Vec<String>, Vec<String>) {
        let (mut reads, mut writes) = (Vec::<String>::new(), Vec::<String>::new());
        for charge_point in &self.charge_points {
            for (role, point) in &charge_point.points {
                let list = if role.set_by_program() {
                    &mut reads
                } else {
                    &mut writes
                };
                if !list.iter().any(|p| p.eq_ignore_ascii_case(&point.path)) {
                    list.push(point.path.clone());
                }
            }
        }
        reads.retain(|r| !writes.iter().any(|w| w.eq_ignore_ascii_case(r)));
        (reads, writes)
    }

    /// The address and port to listen on.
    pub fn listen(&self) -> Result<std::net::SocketAddr, String> {
        let host: std::net::IpAddr = match self.host.trim() {
            "" => std::net::Ipv4Addr::UNSPECIFIED.into(),
            host => host
                .parse()
                .map_err(|_| format!("the address to listen on {host:?}: an IP address"))?,
        };
        Ok((host, self.port).into())
    }

    /// Whether an id tag may charge.
    pub fn accepts(&self, tag: &str) -> bool {
        self.accept_all || self.id_tags.iter().any(|t| t.eq_ignore_ascii_case(tag))
    }
}

/// A charge point identity: what a charger puts last in its address.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}

/// An OCPP id tag: at most 20 printable ASCII characters.
pub fn valid_tag(tag: &str) -> bool {
    !tag.is_empty() && tag.len() <= 20 && tag.bytes().all(|b| (0x21..0x7f).contains(&b))
}

/// The name of a secret of the PLC.
pub fn valid_secret_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether `kind` is a number.
pub fn number(kind: &str) -> bool {
    integer(kind) || matches!(kind, "REAL" | "LREAL")
}

/// Whether `kind` is a whole number.
pub fn integer(kind: &str) -> bool {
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
    )
}

/// Whether `kind` is a STRING (with or without a length).
pub fn text(kind: &str) -> bool {
    kind == "STRING" || (kind.starts_with("STRING[") && kind.ends_with(']'))
}

/// A value as a number.
pub fn value_number(value: &IecValue) -> Option<f64> {
    Some(match value {
        IecValue::Bool(v) => f64::from(u8::from(*v)),
        IecValue::Sint(v) => *v as f64,
        IecValue::Int(v) => *v as f64,
        IecValue::Dint(v) => *v as f64,
        IecValue::Lint(v) => *v as f64,
        IecValue::Usint(v) | IecValue::Byte(v) => *v as f64,
        IecValue::Uint(v) | IecValue::Word(v) => *v as f64,
        IecValue::Udint(v) | IecValue::Dword(v) => *v as f64,
        IecValue::Ulint(v) | IecValue::Lword(v) => *v as f64,
        IecValue::Real(v) => *v as f64,
        IecValue::Lreal(v) => *v,
        _ => return None,
    })
}

/// A number as a value of `kind`; an integer type takes the nearest whole number within its
/// range.
pub fn number_value(kind: &str, number: f64) -> Option<IecValue> {
    if !number.is_finite() {
        return None;
    }
    let whole = number.round();
    let fits = |low: f64, high: f64| (low..=high).contains(&whole);
    Some(match kind {
        "REAL" => IecValue::Real(number as f32),
        "LREAL" => IecValue::Lreal(number),
        "SINT" if fits(-128., 127.) => IecValue::Sint(whole as i8),
        "INT" if fits(-32768., 32767.) => IecValue::Int(whole as i16),
        "DINT" if fits(-2147483648., 2147483647.) => IecValue::Dint(whole as i32),
        "LINT" if fits(-9.2e18, 9.2e18) => IecValue::Lint(whole as i64),
        "USINT" if fits(0., 255.) => IecValue::Usint(whole as u8),
        "BYTE" if fits(0., 255.) => IecValue::Byte(whole as u8),
        "UINT" if fits(0., 65535.) => IecValue::Uint(whole as u16),
        "WORD" if fits(0., 65535.) => IecValue::Word(whole as u16),
        "UDINT" if fits(0., 4294967295.) => IecValue::Udint(whole as u32),
        "DWORD" if fits(0., 4294967295.) => IecValue::Dword(whole as u32),
        "ULINT" if fits(0., 1.8e19) => IecValue::Ulint(whole as u64),
        _ => return None,
    })
}

/// A text as a value of `kind` (`STRING` or `STRING[n]`), cut to its length.
pub fn text_value(kind: &str, text: &str) -> Option<IecValue> {
    let limit = match kind
        .strip_prefix("STRING[")
        .and_then(|k| k.strip_suffix(']'))
    {
        Some(n) => n.trim().parse::<usize>().ok()?,
        None if kind == "STRING" => 80,
        None => return None,
    }
    .min(plc_runtime_client::MAX_STRING_BYTES);
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Some(IecValue::String(text[..end].to_owned()))
}
