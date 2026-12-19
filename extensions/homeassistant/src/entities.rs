//! The Home Assistant setup and its rules: the entities of the PLC as one Home Assistant device,
//! announced with Home Assistant's MQTT discovery (a retained config message under the discovery
//! prefix), their states, and the commands for the entities that write: a switch, a number, a
//! select, a button, and the setpoint and on/off of a climate entity.
//!
//! Every entity belongs to one Home Assistant device, the PLC. Its availability is the broker's
//! status topic (`online`, and `offline` as the last will). The service sends the configs again
//! when Home Assistant says it has started (`online` on `<prefix>/status`), and removes the
//! configs of entities that are no longer in the setup (an empty retained message).
//!
//! Topics, with `<base>` the setup's topic base and `<id>` the entity's id:
//! - state: `<base>/<id>/state`; a climate entity: `<base>/<id>/current`, `<base>/<id>/target`,
//!   `<base>/<id>/action`, `<base>/<id>/mode`;
//! - command: `<base>/<id>/set`; a climate entity: `<base>/<id>/target/set`,
//!   `<base>/<id>/mode/set`.
//!
//! Only what the setup lists can be written, within its limits; the service checks the payload
//! and writes nothing else. The functions here are pure, so the setup tool and tests use them too.
//! (Runtime v0.78.0 had this in its own data sources; since v0.80.0 it is only the extension's.)
use plc_runtime_client::IecValue;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// The units Home Assistant takes for a device class (the classes the editor offers).
pub fn units_of(class: &str) -> Option<&'static [&'static str]> {
    Some(match class {
        "temperature" => &["°C", "°F", "K"],
        "humidity" => &["%"],
        "power" => &["mW", "W", "kW", "MW", "GW", "TW", "BTU/h"],
        "energy" => &[
            "mWh", "Wh", "kWh", "MWh", "GWh", "TWh", "MJ", "GJ", "cal", "kcal", "Mcal", "Gcal",
        ],
        "voltage" => &["µV", "mV", "V", "kV", "MV"],
        "current" => &["mA", "A"],
        "frequency" => &["Hz", "kHz", "MHz", "GHz"],
        "pressure" => &[
            "Pa", "hPa", "kPa", "bar", "cbar", "mbar", "mmHg", "inHg", "psi",
        ],
        "illuminance" => &["lx"],
        "carbon_dioxide" => &["ppm"],
        "duration" => &["d", "h", "min", "s", "ms"],
        _ => return None,
    })
}

/// The discovery prefix Home Assistant listens to unless set otherwise.
pub const DEFAULT_PREFIX: &str = "homeassistant";
pub const MAX_ENTITIES: usize = 512;
pub const MAX_OPTIONS: usize = 32;
pub const MAX_ID: usize = 64;
pub const MAX_TEXT: usize = 128;
/// What Home Assistant's button sends.
pub const PRESS: &str = "PRESS";

fn default_prefix() -> String {
    DEFAULT_PREFIX.into()
}

fn default_min_interval() -> u32 {
    500
}

/// The kind of a Home Assistant entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Component {
    /// A number or text the program has.
    Sensor,
    /// A BOOL the program has.
    BinarySensor,
    /// A BOOL Home Assistant turns on and off.
    Switch,
    /// A number Home Assistant sets, within `min`..`max`.
    Number,
    /// An integer Home Assistant sets to one of `options`, shown by their labels.
    Select,
    /// A BOOL the runtime sets TRUE when Home Assistant presses the button; the program sets it
    /// FALSE again when it has done what the button asks.
    Button,
    /// A thermostat: the room temperature (`path`), the setpoint (`target`), and optionally
    /// whether it heats now (`heating`) and whether it is on (`enable`).
    Climate,
}

impl Component {
    pub fn key(self) -> &'static str {
        match self {
            Component::Sensor => "sensor",
            Component::BinarySensor => "binary_sensor",
            Component::Switch => "switch",
            Component::Number => "number",
            Component::Select => "select",
            Component::Button => "button",
            Component::Climate => "climate",
        }
    }
}

/// A program variable and its IEC type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub path: String,
    #[serde(rename = "type")]
    pub kind: String,
}

/// One choice of a select: the value the program has, and the label Home Assistant shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectOption {
    pub value: i64,
    pub label: String,
}

/// One entity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entity {
    /// Unique within the setup: `a`–`z`, `0`–`9`, `_`.
    pub id: String,
    pub name: String,
    pub component: Component,
    /// The variable the entity shows (a climate entity: the room temperature; a button: the
    /// BOOL it sets).
    pub path: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unit: String,
    /// Home Assistant's device class, for example `temperature`, `power`, `energy`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device_class: String,
    /// `measurement`, `total` or `total_increasing` (sensors).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub state_class: String,
    /// `mdi:…`
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    /// A number's or a climate entity's limits and step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<f64>,
    /// A climate entity's setpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Point>,
    /// A climate entity's BOOL that says it heats now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heating: Option<Point>,
    /// A climate entity's BOOL that turns it on and off (modes `heat` and `off`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable: Option<Point>,
    /// A select's choices.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<SelectOption>,
}

/// The PLC as a device in Home Assistant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Device {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub suggested_area: String,
}

/// Home Assistant on one MQTT broker.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HomeAssistant {
    /// Home Assistant's discovery prefix.
    #[serde(default = "default_prefix")]
    pub prefix: String,
    /// The PLC's id among Home Assistant's devices: letters, digits, `_`, `-`.
    pub node_id: String,
    /// The topic the entities' states and commands go under, for example `procerion/house`.
    pub base: String,
    /// A changed state goes at most this often (100–60000 ms).
    #[serde(default = "default_min_interval")]
    pub min_interval_ms: u32,
    pub device: Device,
    pub entities: Vec<Entity>,
}

/// What a state topic carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The entity's own value (`state`), or a climate entity's room temperature (`current`).
    Value,
    /// A climate entity's setpoint.
    Target,
    /// A climate entity's `heating`, as `heating`/`idle`.
    Action,
    /// A climate entity's `enable`, as `heat`/`off`.
    Mode,
}

impl Part {
    fn name(self, component: Component) -> &'static str {
        match self {
            Part::Value if component == Component::Climate => "current",
            Part::Value => "state",
            Part::Target => "target",
            Part::Action => "action",
            Part::Mode => "mode",
        }
    }
}

/// One state the runtime reads and publishes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub entity: usize,
    pub part: Part,
    pub point: Point,
    pub topic: String,
}

/// A command Home Assistant sent, checked: write `value` to the point.
#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    pub entity: usize,
    pub point: Point,
    pub value: IecValue,
}

const INTEGERS: [&str; 11] = [
    "SINT", "INT", "DINT", "LINT", "USINT", "UINT", "UDINT", "ULINT", "BYTE", "WORD", "DWORD",
];

fn is_integer(kind: &str) -> bool {
    INTEGERS.contains(&kind)
}

fn is_number(kind: &str) -> bool {
    is_integer(kind) || matches!(kind, "REAL" | "LREAL")
}

fn plain(text: &str, most: usize) -> bool {
    text.chars().count() <= most && !text.chars().any(char::is_control)
}

/// Lower-case letters, digits and `_`; for a device also upper-case letters and `-`.
fn identifier(text: &str, device: bool) -> bool {
    !text.is_empty()
        && text.len() <= MAX_ID
        && text.chars().all(|c| {
            c.is_ascii_lowercase()
                || c.is_ascii_digit()
                || c == '_'
                || (device && (c.is_ascii_uppercase() || c == '-'))
        })
}

/// The smallest and largest value an integer type holds.
fn integer_range(kind: &str) -> (f64, f64) {
    match kind {
        "SINT" => (i8::MIN as f64, i8::MAX as f64),
        "INT" => (i16::MIN as f64, i16::MAX as f64),
        "DINT" => (i32::MIN as f64, i32::MAX as f64),
        "LINT" => (i64::MIN as f64, i64::MAX as f64),
        "USINT" | "BYTE" => (0., u8::MAX as f64),
        "UINT" | "WORD" => (0., u16::MAX as f64),
        "UDINT" | "DWORD" => (0., u32::MAX as f64),
        _ => (0., u64::MAX as f64),
    }
}

/// A number as a value of `kind`; an integer type takes the nearest whole number.
pub fn number_value(kind: &str, number: f64) -> Option<IecValue> {
    if !number.is_finite() {
        return None;
    }
    if is_integer(kind) {
        let whole = number.round();
        let (low, high) = integer_range(kind);
        if whole < low || whole > high {
            return None;
        }
        return Some(match kind {
            "SINT" => IecValue::Sint(whole as i8),
            "INT" => IecValue::Int(whole as i16),
            "DINT" => IecValue::Dint(whole as i32),
            "LINT" => IecValue::Lint(whole as i64),
            "USINT" => IecValue::Usint(whole as u8),
            "UINT" => IecValue::Uint(whole as u16),
            "UDINT" => IecValue::Udint(whole as u32),
            "ULINT" => IecValue::Ulint(whole as u64),
            "BYTE" => IecValue::Byte(whole as u8),
            "WORD" => IecValue::Word(whole as u16),
            _ => IecValue::Dword(whole as u32),
        });
    }
    match kind {
        "REAL" => Some(IecValue::Real(number as f32)),
        "LREAL" => Some(IecValue::Lreal(number)),
        _ => None,
    }
}

/// A value as a number; none for BOOL, TIME and STRING.
pub fn value_number(value: &IecValue) -> Option<f64> {
    Some(match value {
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

impl Entity {
    /// Whether Home Assistant writes to it.
    pub fn writes(&self) -> bool {
        matches!(
            self.component,
            Component::Switch
                | Component::Number
                | Component::Select
                | Component::Button
                | Component::Climate
        )
    }

    /// Every variable the entity uses, and whether Home Assistant may write it.
    pub fn points(&self) -> Vec<(Point, bool)> {
        let own = Point {
            path: self.path.clone(),
            kind: self.kind.clone(),
        };
        let mut all = vec![(own, self.writes() && self.component != Component::Climate)];
        if let Some(target) = &self.target {
            all.push((target.clone(), true));
        }
        if let Some(heating) = &self.heating {
            all.push((heating.clone(), false));
        }
        if let Some(enable) = &self.enable {
            all.push((enable.clone(), true));
        }
        all
    }

    fn check(&self) -> Result<(), String> {
        let what = format!("Home Assistant entity {}", self.id);
        if !identifier(&self.id, false) {
            return Err(format!(
                "Home Assistant entity {:?}: an id of a–z, 0–9 and '_', at most {MAX_ID}",
                self.id
            ));
        }
        if self.name.trim().is_empty() || !plain(&self.name, MAX_TEXT) {
            return Err(format!("{what}: a name of at most {MAX_TEXT} characters"));
        }
        for text in [&self.unit, &self.icon] {
            if !plain(text, 64) {
                return Err(format!("{what}: {text:?} cannot be used"));
            }
        }
        for class in [&self.device_class, &self.state_class] {
            if class.len() > 64 || !class.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
                return Err(format!("{what}: the class {class:?} cannot be used"));
            }
        }
        if !self.state_class.is_empty()
            && !matches!(
                self.state_class.as_str(),
                "measurement" | "total" | "total_increasing"
            )
        {
            return Err(format!(
                "{what}: state_class measurement, total or total_increasing"
            ));
        }
        // Home Assistant refuses a sensor or number whose unit does not belong to its device
        // class, and an energy or money value measured instead of counted (the entity is then
        // never made, with only a line in Home Assistant's log).
        if matches!(self.component, Component::Sensor | Component::Number) {
            if let Some(units) = units_of(&self.device_class) {
                if !units.contains(&self.unit.trim()) {
                    return Err(format!(
                        "{what}: Home Assistant takes {} for {}, not {:?}",
                        units.join(", "),
                        self.device_class,
                        self.unit.trim()
                    ));
                }
            }
            if matches!(self.device_class.as_str(), "energy" | "monetary")
                && self.state_class == "measurement"
            {
                return Err(format!(
                    "{what}: Home Assistant counts {}: state_class total or total_increasing",
                    self.device_class
                ));
            }
            if plc_runtime_client::datasources::is_string_type(&self.kind)
                && (!self.state_class.is_empty() || !self.unit.trim().is_empty())
            {
                return Err(format!(
                    "{what}: a text has neither unit nor state_class in Home Assistant"
                ));
            }
        }
        for (point, _) in self.points() {
            if point.path.trim().is_empty() || point.path.len() > 1024 {
                return Err(format!("{what}: a variable has no path"));
            }
        }
        let kind = self.kind.as_str();
        let fits = match self.component {
            Component::Sensor => {
                is_number(kind) || plc_runtime_client::datasources::is_string_type(kind)
            }
            Component::BinarySensor | Component::Switch | Component::Button => kind == "BOOL",
            Component::Number | Component::Climate => is_number(kind),
            Component::Select => is_integer(kind),
        };
        if !fits {
            return Err(format!(
                "{what}: a {} cannot show a {kind}",
                self.component.key()
            ));
        }
        for limit in [self.min, self.max, self.step].into_iter().flatten() {
            if !limit.is_finite() {
                return Err(format!("{what}: the limits must be numbers"));
            }
        }
        if matches!(self.component, Component::Number | Component::Climate) {
            let (Some(min), Some(max)) = (self.min, self.max) else {
                return Err(format!("{what}: a lowest and a highest value"));
            };
            if min >= max {
                return Err(format!(
                    "{what}: the lowest value must be below the highest"
                ));
            }
            if self.step.is_some_and(|step| step <= 0.) {
                return Err(format!("{what}: the step must be above 0"));
            }
        }
        if self.component == Component::Climate {
            let Some(target) = &self.target else {
                return Err(format!("{what}: a climate entity needs its setpoint"));
            };
            if !is_number(&target.kind) {
                return Err(format!("{what}: the setpoint must be a number"));
            }
            for point in [&self.heating, &self.enable].into_iter().flatten() {
                if point.kind != "BOOL" {
                    return Err(format!("{what}: {} must be a BOOL", point.path));
                }
            }
        } else if self.target.is_some() || self.heating.is_some() || self.enable.is_some() {
            return Err(format!(
                "{what}: only a climate entity has a setpoint, heating and on/off"
            ));
        }
        if self.component == Component::Select {
            if self.options.is_empty() || self.options.len() > MAX_OPTIONS {
                return Err(format!("{what}: 1–{MAX_OPTIONS} choices"));
            }
            for (at, option) in self.options.iter().enumerate() {
                if option.label.trim().is_empty() || !plain(&option.label, MAX_TEXT) {
                    return Err(format!("{what}: a choice has no label"));
                }
                if number_value(kind, option.value as f64).is_none() {
                    return Err(format!("{what}: {} does not fit a {kind}", option.value));
                }
                if self.options[..at]
                    .iter()
                    .any(|o| o.value == option.value || o.label == option.label)
                {
                    return Err(format!(
                        "{what}: the choice {} is there twice",
                        option.label
                    ));
                }
            }
        } else if !self.options.is_empty() {
            return Err(format!("{what}: only a select has choices"));
        }
        Ok(())
    }

    /// The text Home Assistant gets for a state.
    pub fn state_text(&self, part: Part, value: &IecValue) -> Option<String> {
        match (part, value) {
            (Part::Action, IecValue::Bool(on)) => Some(if *on { "heating" } else { "idle" }.into()),
            (Part::Mode, IecValue::Bool(on)) => Some(if *on { "heat" } else { "off" }.into()),
            (Part::Value, IecValue::Bool(on)) => Some(if *on { "true" } else { "false" }.into()),
            (Part::Value, IecValue::String(text)) => Some(text.clone()),
            (_, value) => {
                let number = value_number(value)?;
                if self.component == Component::Select && part == Part::Value {
                    return Some(
                        self.options
                            .iter()
                            .find(|o| o.value as f64 == number)
                            .map_or_else(|| number.to_string(), |o| o.label.clone()),
                    );
                }
                Some(match value {
                    // The shortest text that gives the same REAL, not its f64 digits.
                    IecValue::Real(v) => v.to_string(),
                    IecValue::Lreal(v) => v.to_string(),
                    _ => number.to_string(),
                })
            }
        }
    }
}

impl HomeAssistant {
    /// Every rule the runtime holds a setup to; `status_topic` is the broker's, which gives
    /// Home Assistant the PLC's availability.
    pub fn check(&self, status_topic: &str) -> Result<(), String> {
        if status_topic.is_empty() {
            return Err("Home Assistant needs the broker's status topic (online/offline)".into());
        }
        if !plc_runtime_client::mqtt::valid_topic(&self.prefix) || self.prefix.ends_with('/') {
            return Err(format!(
                "Home Assistant: the prefix {:?} cannot be used",
                self.prefix
            ));
        }
        if !plc_runtime_client::mqtt::valid_topic(&self.base) || self.base.ends_with('/') {
            return Err(format!(
                "Home Assistant: the topic base {:?} cannot be used",
                self.base
            ));
        }
        if self.base == self.prefix || self.base.starts_with(&format!("{}/", self.prefix)) {
            return Err(
                "Home Assistant: the topic base must lie outside the discovery prefix".into(),
            );
        }
        if !identifier(&self.node_id, true) {
            return Err(format!(
                "Home Assistant: the node id {:?} takes letters, digits, '_' and '-', at most {MAX_ID}",
                self.node_id
            ));
        }
        if !(100..=60_000).contains(&self.min_interval_ms) {
            return Err("Home Assistant: min_interval_ms 100–60000".into());
        }
        if self.device.name.trim().is_empty() || !plain(&self.device.name, MAX_TEXT) {
            return Err(format!(
                "Home Assistant: a device name of at most {MAX_TEXT} characters"
            ));
        }
        if !plain(&self.device.model, MAX_TEXT) || !plain(&self.device.suggested_area, MAX_TEXT) {
            return Err("Home Assistant: the device's model or area cannot be used".into());
        }
        if self.entities.is_empty() || self.entities.len() > MAX_ENTITIES {
            return Err(format!("Home Assistant: 1–{MAX_ENTITIES} entities"));
        }
        for (at, entity) in self.entities.iter().enumerate() {
            entity.check()?;
            if self.entities[..at]
                .iter()
                .any(|other| other.id == entity.id)
            {
                return Err(format!(
                    "Home Assistant: the entity {} is there twice",
                    entity.id
                ));
            }
        }
        Ok(())
    }

    /// The topic Home Assistant says it started on.
    pub fn birth_topic(&self) -> String {
        format!("{}/status", self.prefix)
    }

    /// The config topic of an entity.
    pub fn config_topic(&self, entity: &Entity) -> String {
        format!(
            "{}/{}/{}/{}/config",
            self.prefix,
            entity.component.key(),
            self.node_id,
            entity.id
        )
    }

    /// A filter for every config this PLC has announced, also of entities since removed.
    pub fn config_filter(&self) -> String {
        format!("{}/+/{}/+/config", self.prefix, self.node_id)
    }

    /// The filters the commands come on.
    pub fn command_filters(&self) -> [String; 2] {
        [
            format!("{}/+/set", self.base),
            format!("{}/+/+/set", self.base),
        ]
    }

    fn topic(&self, entity: &Entity, part: Part) -> String {
        format!(
            "{}/{}/{}",
            self.base,
            entity.id,
            part.name(entity.component)
        )
    }

    fn command_topic(&self, entity: &Entity, part: Part) -> String {
        match part {
            Part::Value => format!("{}/{}/set", self.base, entity.id),
            _ => format!("{}/set", self.topic(entity, part)),
        }
    }

    /// The states to read and publish, in the order of the entities.
    pub fn states(&self) -> Vec<State> {
        let mut all = Vec::new();
        for (index, entity) in self.entities.iter().enumerate() {
            let mut add = |part: Part, point: &Point| {
                all.push(State {
                    entity: index,
                    part,
                    point: point.clone(),
                    topic: self.topic(entity, part),
                })
            };
            if entity.component != Component::Button {
                add(
                    Part::Value,
                    &Point {
                        path: entity.path.clone(),
                        kind: entity.kind.clone(),
                    },
                );
            }
            for (part, point) in [
                (Part::Target, &entity.target),
                (Part::Action, &entity.heating),
                (Part::Mode, &entity.enable),
            ] {
                if let Some(point) = point {
                    add(part, point);
                }
            }
        }
        all
    }

    /// The config message of each entity, as (topic, JSON); `availability` is the broker's
    /// status topic and `version` the runtime's.
    pub fn discovery(&self, availability: &str, version: &str) -> Vec<(String, String)> {
        let mut device = Map::new();
        device.insert("identifiers".into(), json!([self.node_id]));
        device.insert("name".into(), json!(self.device.name));
        device.insert("manufacturer".into(), json!("Procerion"));
        device.insert(
            "model".into(),
            json!(if self.device.model.is_empty() {
                "Procerion Runtime"
            } else {
                &self.device.model
            }),
        );
        device.insert("sw_version".into(), json!(version));
        if !self.device.suggested_area.is_empty() {
            device.insert("suggested_area".into(), json!(self.device.suggested_area));
        }
        self.entities
            .iter()
            .map(|entity| {
                let mut config = Map::new();
                config.insert("name".into(), json!(entity.name));
                config.insert(
                    "unique_id".into(),
                    json!(format!("{}_{}", self.node_id, entity.id)),
                );
                config.insert("availability_topic".into(), json!(availability));
                config.insert("payload_available".into(), json!("online"));
                config.insert("payload_not_available".into(), json!("offline"));
                config.insert("device".into(), Value::Object(device.clone()));
                config.insert(
                    "origin".into(),
                    json!({"name": "Procerion", "sw_version": version}),
                );
                if !entity.icon.is_empty() {
                    config.insert("icon".into(), json!(entity.icon));
                }
                if !entity.device_class.is_empty() {
                    config.insert("device_class".into(), json!(entity.device_class));
                }
                let state = self.topic(entity, Part::Value);
                let command = self.command_topic(entity, Part::Value);
                let unit = |config: &mut Map<String, Value>| {
                    if !entity.unit.is_empty() {
                        config.insert("unit_of_measurement".into(), json!(entity.unit));
                    }
                };
                match entity.component {
                    Component::Sensor => {
                        config.insert("state_topic".into(), json!(state));
                        unit(&mut config);
                        if !entity.state_class.is_empty() {
                            config.insert("state_class".into(), json!(entity.state_class));
                        }
                    }
                    Component::BinarySensor => {
                        config.insert("state_topic".into(), json!(state));
                        config.insert("payload_on".into(), json!("true"));
                        config.insert("payload_off".into(), json!("false"));
                    }
                    Component::Switch => {
                        config.insert("state_topic".into(), json!(state));
                        config.insert("command_topic".into(), json!(command));
                        config.insert("payload_on".into(), json!("true"));
                        config.insert("payload_off".into(), json!("false"));
                        config.insert("state_on".into(), json!("true"));
                        config.insert("state_off".into(), json!("false"));
                    }
                    Component::Number => {
                        config.insert("state_topic".into(), json!(state));
                        config.insert("command_topic".into(), json!(command));
                        config.insert("min".into(), json!(entity.min));
                        config.insert("max".into(), json!(entity.max));
                        config.insert(
                            "step".into(),
                            json!(entity.step.unwrap_or(if is_integer(&entity.kind) {
                                1.
                            } else {
                                0.1
                            })),
                        );
                        unit(&mut config);
                    }
                    Component::Select => {
                        config.insert("state_topic".into(), json!(state));
                        config.insert("command_topic".into(), json!(command));
                        config.insert(
                            "options".into(),
                            json!(entity.options.iter().map(|o| &o.label).collect::<Vec<_>>()),
                        );
                    }
                    Component::Button => {
                        config.insert("command_topic".into(), json!(command));
                        config.insert("payload_press".into(), json!(PRESS));
                    }
                    Component::Climate => {
                        config.insert("current_temperature_topic".into(), json!(state));
                        config.insert(
                            "temperature_state_topic".into(),
                            json!(self.topic(entity, Part::Target)),
                        );
                        config.insert(
                            "temperature_command_topic".into(),
                            json!(self.command_topic(entity, Part::Target)),
                        );
                        config.insert("min_temp".into(), json!(entity.min));
                        config.insert("max_temp".into(), json!(entity.max));
                        config.insert("temp_step".into(), json!(entity.step.unwrap_or(0.5)));
                        config.insert(
                            "temperature_unit".into(),
                            json!(if entity.unit.contains('F') { "F" } else { "C" }),
                        );
                        if entity.enable.is_some() {
                            config.insert("modes".into(), json!(["off", "heat"]));
                            config.insert(
                                "mode_state_topic".into(),
                                json!(self.topic(entity, Part::Mode)),
                            );
                            config.insert(
                                "mode_command_topic".into(),
                                json!(self.command_topic(entity, Part::Mode)),
                            );
                        } else {
                            config.insert("modes".into(), json!(["heat"]));
                        }
                        if entity.heating.is_some() {
                            config.insert(
                                "action_topic".into(),
                                json!(self.topic(entity, Part::Action)),
                            );
                        }
                    }
                }
                (self.config_topic(entity), Value::Object(config).to_string())
            })
            .collect()
    }

    /// Whether a config topic belongs to an entity of the setup.
    pub fn announces(&self, topic: &str) -> bool {
        self.entities
            .iter()
            .any(|entity| self.config_topic(entity) == topic)
    }

    /// A message on `topic`: none when it is not a command of this setup; otherwise the value
    /// to write, or why not.
    pub fn command(&self, topic: &str, payload: &[u8]) -> Option<Result<Command, String>> {
        let rest = topic.strip_prefix(&self.base)?.strip_prefix('/')?;
        let rest = rest.strip_suffix("/set")?;
        let (id, part) = match rest.split_once('/') {
            None => (rest, Part::Value),
            Some((id, "target")) => (id, Part::Target),
            Some((id, "mode")) => (id, Part::Mode),
            Some(_) => return None,
        };
        let (index, entity) = self.entities.iter().enumerate().find(|(_, e)| e.id == id)?;
        let text = match std::str::from_utf8(payload) {
            Ok(text) => text.trim(),
            Err(_) => return Some(Err(format!("{}: the command is not text", entity.id))),
        };
        let refuse = |why: &str| Some(Err(format!("{}: {why} ({text:?})", entity.id)));
        let own = Point {
            path: entity.path.clone(),
            kind: entity.kind.clone(),
        };
        let bool_of = |text: &str| match text.to_ascii_lowercase().as_str() {
            "true" | "on" | "1" => Some(true),
            "false" | "off" | "0" => Some(false),
            _ => None,
        };
        let number = |kind: &str| -> Result<IecValue, String> {
            let n: f64 = text.parse().map_err(|_| "not a number".to_string())?;
            let (min, max) = (
                entity.min.unwrap_or(f64::MIN),
                entity.max.unwrap_or(f64::MAX),
            );
            // A little slack for the decimals Home Assistant writes.
            let slack = (max - min).abs() * 1e-9;
            if n < min - slack || n > max + slack {
                return Err(format!("outside {min}–{max}"));
            }
            number_value(kind, n).ok_or_else(|| format!("does not fit a {kind}"))
        };
        let (point, value) = match (entity.component, part) {
            (Component::Switch, Part::Value) => match bool_of(text) {
                Some(on) => (own, IecValue::Bool(on)),
                None => return refuse("not on or off"),
            },
            (Component::Button, Part::Value) => {
                if text != PRESS {
                    return refuse("not a press");
                }
                (own, IecValue::Bool(true))
            }
            (Component::Number, Part::Value) => match number(&entity.kind) {
                Ok(value) => (own, value),
                Err(why) => return refuse(&why),
            },
            (Component::Select, Part::Value) => {
                let chosen = entity.options.iter().find(|o| o.label == text).or_else(|| {
                    text.parse::<i64>()
                        .ok()
                        .and_then(|v| entity.options.iter().find(|o| o.value == v))
                });
                match chosen.and_then(|o| number_value(&entity.kind, o.value as f64)) {
                    Some(value) => (own, value),
                    None => return refuse("not one of the choices"),
                }
            }
            (Component::Climate, Part::Target) => {
                let target = entity.target.clone()?;
                match number(&target.kind) {
                    Ok(value) => (target, value),
                    Err(why) => return refuse(&why),
                }
            }
            (Component::Climate, Part::Mode) => {
                let enable = entity.enable.clone()?;
                match text {
                    "heat" => (enable, IecValue::Bool(true)),
                    "off" => (enable, IecValue::Bool(false)),
                    _ => return refuse("not heat or off"),
                }
            }
            _ => return None,
        };
        Some(Ok(Command {
            entity: index,
            point,
            value,
        }))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn entity(id: &str, component: Component, path: &str, kind: &str) -> Entity {
        Entity {
            id: id.into(),
            name: id.into(),
            component,
            path: path.into(),
            kind: kind.into(),
            unit: String::new(),
            device_class: String::new(),
            state_class: String::new(),
            icon: String::new(),
            min: None,
            max: None,
            step: None,
            target: None,
            heating: None,
            enable: None,
            options: Vec::new(),
        }
    }

    pub(crate) fn house() -> HomeAssistant {
        let point = |path: &str, kind: &str| Point {
            path: path.into(),
            kind: kind.into(),
        };
        HomeAssistant {
            prefix: DEFAULT_PREFIX.into(),
            node_id: "house-plc".into(),
            base: "procerion/house".into(),
            min_interval_ms: 500,
            device: Device {
                name: "House PLC".into(),
                model: String::new(),
                suggested_area: String::new(),
            },
            entities: vec![
                Entity {
                    unit: "W".into(),
                    device_class: "power".into(),
                    state_class: "measurement".into(),
                    ..entity("power", Component::Sensor, "Main.Power", "REAL")
                },
                entity("door", Component::BinarySensor, "Main.Door", "BOOL"),
                entity("floor_heat", Component::Switch, "Main.FloorHeat", "BOOL"),
                Entity {
                    min: Some(0.),
                    max: Some(100.),
                    unit: "%".into(),
                    ..entity("fan", Component::Number, "Main.Fan", "INT")
                },
                Entity {
                    options: vec![
                        SelectOption {
                            value: 0,
                            label: "Away".into(),
                        },
                        SelectOption {
                            value: 1,
                            label: "Home".into(),
                        },
                    ],
                    ..entity("scene", Component::Select, "Main.Scene", "INT")
                },
                entity("reset", Component::Button, "Main.Reset", "BOOL"),
                Entity {
                    min: Some(5.),
                    max: Some(30.),
                    step: Some(0.5),
                    unit: "°C".into(),
                    target: Some(point("Main.LivingSet", "REAL")),
                    heating: Some(point("Main.LivingHeat", "BOOL")),
                    enable: Some(point("Main.LivingOn", "BOOL")),
                    ..entity("living", Component::Climate, "Main.LivingTemp", "REAL")
                },
            ],
        }
    }

    #[test]
    fn the_setup_is_checked() {
        let good = house();
        good.check("procerion/house/status").unwrap();
        assert!(good.check("").unwrap_err().contains("status topic"));
        let broken = |change: &dyn Fn(&mut HomeAssistant)| {
            let mut setup = house();
            change(&mut setup);
            setup.check("s").unwrap_err()
        };
        assert!(broken(&|s| s.entities[1].kind = "INT".into())
            .contains("binary_sensor cannot show a INT"));
        assert!(broken(&|s| s.entities[3].max = Some(-1.)).contains("below the highest"));
        assert!(broken(&|s| s.entities[3].min = None).contains("lowest and a highest"));
        assert!(broken(&|s| s.entities[6].target = None).contains("setpoint"));
        assert!(broken(&|s| s.entities[4].options[1].value = 0).contains("twice"));
        assert!(broken(&|s| s.entities[2].id = "Floor heat".into()).contains("an id of"));
        assert!(broken(&|s| s.entities[2].id = "power".into()).contains("there twice"));
        assert!(
            broken(&|s| s.base = "homeassistant/x".into()).contains("outside the discovery prefix")
        );
        assert!(broken(&|s| s.base = "a/+/b".into()).contains("topic base"));
        assert!(broken(&|s| s.node_id = "house plc".into()).contains("node id"));
        assert!(broken(&|s| s.entities[0].state_class = "sometimes".into()).contains("state_class"));
        assert!(
            broken(&|s| s.entities[0].heating = s.entities[6].heating.clone())
                .contains("only a climate")
        );
    }

    #[test]
    fn each_entity_is_announced_with_its_topics() {
        let setup = house();
        let configs = setup.discovery("procerion/house/status", "procerion-runtime 0.78.0");
        assert_eq!(configs.len(), 7);
        let config = |topic: &str| -> Value {
            serde_json::from_str(&configs.iter().find(|(t, _)| t == topic).unwrap().1).unwrap()
        };
        let power = config("homeassistant/sensor/house-plc/power/config");
        assert_eq!(power["state_topic"], "procerion/house/power/state");
        assert_eq!(power["unit_of_measurement"], "W");
        assert_eq!(power["device_class"], "power");
        assert_eq!(power["unique_id"], "house-plc_power");
        assert_eq!(power["availability_topic"], "procerion/house/status");
        assert_eq!(power["device"]["identifiers"][0], "house-plc");
        assert_eq!(power["device"]["sw_version"], "procerion-runtime 0.78.0");
        let fan = config("homeassistant/number/house-plc/fan/config");
        assert_eq!(fan["command_topic"], "procerion/house/fan/set");
        assert_eq!(
            (
                fan["min"].as_f64(),
                fan["max"].as_f64(),
                fan["step"].as_f64()
            ),
            (Some(0.), Some(100.), Some(1.))
        );
        assert_eq!(
            config("homeassistant/select/house-plc/scene/config")["options"],
            json!(["Away", "Home"])
        );
        assert_eq!(
            config("homeassistant/button/house-plc/reset/config")["payload_press"],
            "PRESS"
        );
        let living = config("homeassistant/climate/house-plc/living/config");
        assert_eq!(
            living["current_temperature_topic"],
            "procerion/house/living/current"
        );
        assert_eq!(
            living["temperature_command_topic"],
            "procerion/house/living/target/set"
        );
        assert_eq!(
            living["mode_command_topic"],
            "procerion/house/living/mode/set"
        );
        assert_eq!(living["action_topic"], "procerion/house/living/action");
        assert_eq!(living["modes"], json!(["off", "heat"]));
        assert!(setup.announces("homeassistant/climate/house-plc/living/config"));
        assert!(!setup.announces("homeassistant/sensor/house-plc/gone/config"));
        assert!(mqtt_matches(
            &setup.config_filter(),
            "homeassistant/sensor/house-plc/gone/config"
        ));
        // Every state but the button's.
        let states = setup.states();
        assert_eq!(states.len(), 9);
        assert!(states.iter().all(|s| s.point.path != "Main.Reset"));
        assert!(states
            .iter()
            .any(|s| s.topic == "procerion/house/living/action" && s.part == Part::Action));
    }

    fn mqtt_matches(filter: &str, topic: &str) -> bool {
        plc_runtime_client::mqtt::matches(filter, topic)
    }

    #[test]
    fn states_are_written_as_home_assistant_reads_them() {
        let setup = house();
        let e = &setup.entities;
        assert_eq!(
            e[0].state_text(Part::Value, &IecValue::Real(21.3))
                .as_deref(),
            Some("21.3")
        );
        assert_eq!(
            e[1].state_text(Part::Value, &IecValue::Bool(true))
                .as_deref(),
            Some("true")
        );
        assert_eq!(
            e[3].state_text(Part::Value, &IecValue::Int(40)).as_deref(),
            Some("40")
        );
        assert_eq!(
            e[4].state_text(Part::Value, &IecValue::Int(1)).as_deref(),
            Some("Home")
        );
        assert_eq!(
            e[4].state_text(Part::Value, &IecValue::Int(7)).as_deref(),
            Some("7")
        );
        assert_eq!(
            e[6].state_text(Part::Action, &IecValue::Bool(true))
                .as_deref(),
            Some("heating")
        );
        assert_eq!(
            e[6].state_text(Part::Mode, &IecValue::Bool(false))
                .as_deref(),
            Some("off")
        );
    }

    #[test]
    fn commands_write_only_what_the_setup_allows() {
        let setup = house();
        let ok =
            |topic: &str, payload: &str| setup.command(topic, payload.as_bytes()).unwrap().unwrap();
        let refused = |topic: &str, payload: &str| {
            setup
                .command(topic, payload.as_bytes())
                .unwrap()
                .unwrap_err()
        };
        let switch = ok("procerion/house/floor_heat/set", "true");
        assert_eq!(
            (switch.point.path.as_str(), switch.value.clone()),
            ("Main.FloorHeat", IecValue::Bool(true))
        );
        assert_eq!(
            ok("procerion/house/floor_heat/set", "OFF").value,
            IecValue::Bool(false)
        );
        assert_eq!(
            ok("procerion/house/fan/set", "40.0").value,
            IecValue::Int(40)
        );
        assert!(refused("procerion/house/fan/set", "140").contains("outside 0–100"));
        assert!(refused("procerion/house/fan/set", "much").contains("not a number"));
        assert_eq!(
            ok("procerion/house/scene/set", "Home").value,
            IecValue::Int(1)
        );
        assert!(refused("procerion/house/scene/set", "Party").contains("choices"));
        assert_eq!(
            ok("procerion/house/reset/set", "PRESS").value,
            IecValue::Bool(true)
        );
        let set = ok("procerion/house/living/target/set", "21.5");
        assert_eq!(
            (set.point.path.as_str(), set.value.clone()),
            ("Main.LivingSet", IecValue::Real(21.5))
        );
        assert!(refused("procerion/house/living/target/set", "35").contains("outside"));
        assert_eq!(
            ok("procerion/house/living/mode/set", "off").value,
            IecValue::Bool(false)
        );
        // What Home Assistant cannot write, and topics that are not commands.
        assert!(setup.command("procerion/house/power/set", b"5").is_none());
        assert!(setup.command("procerion/house/door/set", b"true").is_none());
        assert!(setup
            .command("procerion/house/living/action/set", b"heating")
            .is_none());
        assert!(setup.command("procerion/house/nothing/set", b"1").is_none());
        assert!(setup.command("procerion/house/fan/state", b"1").is_none());
        assert!(setup.command("elsewhere/fan/set", b"1").is_none());
        assert_eq!(number_value("USINT", -1.), None);
        assert_eq!(number_value("REAL", f64::NAN), None);
    }

    #[test]
    fn the_setup_reads_and_writes_as_json() {
        let setup = house();
        let text = serde_json::to_string(&setup).unwrap();
        assert!(text.contains(r#""component":"binary_sensor""#));
        let back: HomeAssistant = serde_json::from_str(&text).unwrap();
        assert_eq!(back, setup);
        let short: HomeAssistant = serde_json::from_str(
            r#"{"node_id":"n","base":"b","device":{"name":"D"},"entities":[{"id":"x","name":"X","component":"sensor","path":"Main.X","type":"INT"}]}"#,
        )
        .unwrap();
        assert_eq!(
            (short.prefix.as_str(), short.min_interval_ms),
            (DEFAULT_PREFIX, 500)
        );
    }
}
