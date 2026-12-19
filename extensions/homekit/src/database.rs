//! The accessory database the Home app reads: the bridge (accessory 1) and one accessory per
//! configured accessory, each with its information service and the service of its kind, and
//! the characteristics with the values of the program's variables.
//!
//! The types are HomeKit's short UUIDs (`25` is On, `49` a switch). Each bridged accessory has
//! the information service at instance 1 (its characteristics 2–7) and its own service at 8,
//! its characteristics from 9.
use crate::{Accessory, Config, Kind, Point};
use plc_runtime_client::service::Plc;
use plc_runtime_client::IecValue;
use serde_json::{json, Value};

/// HAP status codes.
pub const OK: i64 = 0;
pub const COMMUNICATION: i64 = -70402;
pub const READ_ONLY: i64 = -70404;
pub const NO_EVENTS: i64 = -70406;
pub const MISSING: i64 = -70409;
pub const INVALID: i64 = -70410;

/// Where a characteristic's value comes from, and where a write goes.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Fixed(Value),
    /// The Home app asks the accessory to show itself; written only.
    Identify,
    /// The thermostat's display unit: Celsius, a write is taken and forgotten.
    Units,
    /// A BOOL as a bool.
    Bool(Point),
    /// A BOOL as 0/1 (a contact or a leak); `invert` turns it.
    State {
        point: Point,
        invert: bool,
    },
    /// A number, held within the characteristic's range when shown.
    Number(Point),
    /// A thermostat's current state: 0 off, 1 heating.
    Heating {
        heating: Option<Point>,
        enable: Option<Point>,
    },
    /// A thermostat's target state: 0 off, 1 heat.
    Mode(Option<Point>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Characteristic {
    pub aid: u64,
    pub iid: u64,
    pub kind: &'static str,
    pub format: &'static str,
    pub perms: &'static [&'static str],
    pub unit: Option<&'static str>,
    /// Lowest, highest, step.
    pub range: Option<(f64, f64, f64)>,
    pub valid: Option<Vec<u8>>,
    pub source: Source,
}

const READ: &[&str] = &["pr", "ev"];
const READ_WRITE: &[&str] = &["pr", "pw", "ev"];
const FIXED: &[&str] = &["pr"];
const WRITE: &[&str] = &["pw"];

impl Characteristic {
    pub fn events(&self) -> bool {
        self.perms.contains(&"ev")
    }

    pub fn writable(&self) -> bool {
        self.perms.contains(&"pw")
    }

    pub fn readable(&self) -> bool {
        self.perms.contains(&"pr")
    }

    /// Its value now; none while the program's value is not known.
    pub fn value(&self, plc: &dyn Plc) -> Option<Value> {
        let boolean = |point: &Point| match plc.value(&point.path)? {
            IecValue::Bool(b) => Some(b),
            other => value_number(&other).map(|n| n != 0.),
        };
        Some(match &self.source {
            Source::Fixed(value) => value.clone(),
            Source::Identify => return None,
            Source::Units => json!(0),
            Source::Bool(point) => json!(boolean(point)?),
            Source::State { point, invert } => json!(u8::from(boolean(point)? != *invert)),
            Source::Number(point) => {
                let number = value_number(&plc.value(&point.path)?)?;
                self.shown(number)
            }
            Source::Heating { heating, enable } => {
                let on = match enable {
                    Some(point) => boolean(point)?,
                    None => true,
                };
                let heats = match heating {
                    Some(point) => boolean(point)?,
                    None => on,
                };
                json!(u8::from(on && heats))
            }
            Source::Mode(enable) => json!(match enable {
                Some(point) => u8::from(boolean(point)?),
                None => 1,
            }),
        })
    }

    /// A number as the characteristic shows it: within its range, on its step, whole for an
    /// integer format.
    fn shown(&self, number: f64) -> Value {
        let mut number = number;
        if let Some((low, high, step)) = self.range {
            number = number.clamp(low, high);
            if step > 0. {
                number = low + ((number - low) / step).round() * step;
                number = (number * 1e6).round() / 1e6;
            }
        }
        if self.format == "float" {
            json!(number)
        } else {
            json!(number.round() as i64)
        }
    }

    /// A value for `/accessories`: the known one, or one of the right kind.
    pub fn listed(&self, plc: &dyn Plc) -> Value {
        if let Some(value) = self.value(plc) {
            return value;
        }
        match self.format {
            "bool" => json!(false),
            "string" => json!(""),
            "float" => json!(self.range.map_or(0., |(low, _, _)| low.max(0.))),
            _ => json!(self.range.map_or(0., |(low, _, _)| low.max(0.)) as i64),
        }
    }

    /// Writes what the Home app set; a HAP status on failure.
    pub fn write(&self, plc: &dyn Plc, value: &Value) -> Result<(), i64> {
        if !self.writable() {
            return Err(READ_ONLY);
        }
        let truth = || match value {
            Value::Bool(b) => Some(*b),
            Value::Number(n) => n.as_f64().map(|n| n != 0.),
            _ => None,
        };
        let put = |point: &Point, iec: Option<IecValue>| -> Result<(), i64> {
            let iec = iec.ok_or(INVALID)?;
            plc.write(&point.path, iec).map_err(|_| COMMUNICATION)
        };
        match &self.source {
            Source::Identify | Source::Units => {
                truth().ok_or(INVALID)?;
                Ok(())
            }
            Source::Bool(point) => put(point, truth().map(IecValue::Bool)),
            Source::Number(point) => {
                let number = value.as_f64().ok_or(INVALID)?;
                if let Some((low, high, _)) = self.range {
                    if number < low - 1e-9 || number > high + 1e-9 {
                        return Err(INVALID);
                    }
                }
                put(point, number_value(&point.kind, number))
            }
            Source::Mode(enable) => {
                let mode = value.as_u64().ok_or(INVALID)?;
                let allowed = self.valid.as_deref().unwrap_or(&[]);
                if !allowed.contains(&(mode as u8)) || mode > 255 {
                    return Err(INVALID);
                }
                match enable {
                    Some(point) => put(point, Some(IecValue::Bool(mode == 1))),
                    None => Ok(()),
                }
            }
            _ => Err(READ_ONLY),
        }
    }

    pub fn json(&self, plc: &dyn Plc) -> Value {
        let mut out = json!({
            "iid": self.iid,
            "type": self.kind,
            "perms": self.perms,
            "format": self.format,
        });
        if self.readable() {
            out["value"] = self.listed(plc);
        }
        if let Some(unit) = self.unit {
            out["unit"] = json!(unit);
        }
        if let Some((low, high, step)) = self.range {
            out["minValue"] = number_json(low, self.format);
            out["maxValue"] = number_json(high, self.format);
            out["minStep"] = number_json(step, self.format);
        }
        if let Some(valid) = &self.valid {
            out["valid-values"] = json!(valid);
        }
        out
    }
}

fn number_json(number: f64, format: &str) -> Value {
    if format == "float" {
        json!(number)
    } else {
        json!(number.round() as i64)
    }
}

/// A service of an accessory.
#[derive(Clone, Debug, PartialEq)]
pub struct Service {
    pub iid: u64,
    pub kind: &'static str,
    pub primary: bool,
    /// Indexes into [`Database::characteristics`].
    pub characteristics: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Database {
    /// (aid, services).
    pub accessories: Vec<(u64, Vec<Service>)>,
    pub characteristics: Vec<Characteristic>,
}

struct Builder {
    database: Database,
    aid: u64,
    iid: u64,
}

impl Builder {
    fn accessory(&mut self, aid: u64) {
        self.aid = aid;
        self.iid = 0;
        self.database.accessories.push((aid, Vec::new()));
    }

    fn service(&mut self, kind: &'static str, primary: bool) {
        self.iid += 1;
        let service = Service {
            iid: self.iid,
            kind,
            primary,
            characteristics: Vec::new(),
        };
        if let Some((_, services)) = self.database.accessories.last_mut() {
            services.push(service);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn characteristic(
        &mut self,
        kind: &'static str,
        format: &'static str,
        perms: &'static [&'static str],
        unit: Option<&'static str>,
        range: Option<(f64, f64, f64)>,
        valid: Option<Vec<u8>>,
        source: Source,
    ) {
        self.iid += 1;
        let index = self.database.characteristics.len();
        self.database.characteristics.push(Characteristic {
            aid: self.aid,
            iid: self.iid,
            kind,
            format,
            perms,
            unit,
            range,
            valid,
            source,
        });
        if let Some(service) = self
            .database
            .accessories
            .last_mut()
            .and_then(|(_, s)| s.last_mut())
        {
            service.characteristics.push(index);
        }
    }

    fn fixed(&mut self, kind: &'static str, text: &str) {
        self.characteristic(
            kind,
            "string",
            FIXED,
            None,
            None,
            None,
            Source::Fixed(json!(text)),
        );
    }

    fn information(&mut self, name: &str, model: &str, serial: &str, version: &str) {
        self.service("3E", false);
        self.characteristic("14", "bool", WRITE, None, None, None, Source::Identify);
        self.fixed("20", "Procerion");
        self.fixed("21", model);
        self.fixed("23", name);
        self.fixed("30", serial);
        self.fixed("52", version);
    }

    fn kind(&mut self, accessory: &Accessory) {
        let bool_of = |p: &Point| Source::Bool(p.clone());
        let number_of = |p: &Point| Source::Number(p.clone());
        let percent = Some((0., 100., 1.));
        match accessory.kind {
            Kind::Switch | Kind::Outlet | Kind::Light | Kind::Fan => {
                let service = match accessory.kind {
                    Kind::Switch => "49",
                    Kind::Outlet => "47",
                    Kind::Light => "43",
                    _ => "40",
                };
                self.service(service, true);
                self.characteristic(
                    "25",
                    "bool",
                    READ_WRITE,
                    None,
                    None,
                    None,
                    bool_of(&accessory.value),
                );
                if accessory.kind == Kind::Outlet {
                    self.characteristic(
                        "26",
                        "bool",
                        READ,
                        None,
                        None,
                        None,
                        Source::Fixed(json!(true)),
                    );
                }
                if let (Kind::Light, Some(point)) = (accessory.kind, &accessory.brightness) {
                    self.characteristic(
                        "8",
                        "int",
                        READ_WRITE,
                        Some("percentage"),
                        percent,
                        None,
                        number_of(point),
                    );
                }
            }
            Kind::Temperature => {
                self.service("8A", true);
                self.characteristic(
                    "11",
                    "float",
                    READ,
                    Some("celsius"),
                    Some((-100., 200., 0.1)),
                    None,
                    number_of(&accessory.value),
                );
            }
            Kind::Humidity => {
                self.service("82", true);
                self.characteristic(
                    "10",
                    "float",
                    READ,
                    Some("percentage"),
                    percent,
                    None,
                    number_of(&accessory.value),
                );
            }
            Kind::LightLevel => {
                self.service("84", true);
                self.characteristic(
                    "6B",
                    "float",
                    READ,
                    Some("lux"),
                    Some((0.0001, 100_000., 0.)),
                    None,
                    number_of(&accessory.value),
                );
            }
            Kind::Contact => {
                self.service("80", true);
                let source = Source::State {
                    point: accessory.value.clone(),
                    invert: accessory.invert,
                };
                self.characteristic("6A", "uint8", READ, None, Some((0., 1., 1.)), None, source);
            }
            Kind::Motion => {
                self.service("85", true);
                self.characteristic(
                    "22",
                    "bool",
                    READ,
                    None,
                    None,
                    None,
                    bool_of(&accessory.value),
                );
            }
            Kind::Leak => {
                self.service("83", true);
                let source = Source::State {
                    point: accessory.value.clone(),
                    invert: false,
                };
                self.characteristic("70", "uint8", READ, None, Some((0., 1., 1.)), None, source);
            }
            Kind::Thermostat => {
                self.service("4A", true);
                let heating = Source::Heating {
                    heating: accessory.heating.clone(),
                    enable: accessory.enable.clone(),
                };
                self.characteristic(
                    "F",
                    "uint8",
                    READ,
                    None,
                    Some((0., 2., 1.)),
                    Some(vec![0, 1]),
                    heating,
                );
                let modes = if accessory.enable.is_some() {
                    vec![0, 1]
                } else {
                    vec![1]
                };
                self.characteristic(
                    "33",
                    "uint8",
                    READ_WRITE,
                    None,
                    Some((0., 3., 1.)),
                    Some(modes),
                    Source::Mode(accessory.enable.clone()),
                );
                self.characteristic(
                    "11",
                    "float",
                    READ,
                    Some("celsius"),
                    Some((-100., 200., 0.1)),
                    None,
                    number_of(&accessory.value),
                );
                let (low, high) = accessory.range();
                if let Some(target) = &accessory.target {
                    self.characteristic(
                        "35",
                        "float",
                        READ_WRITE,
                        Some("celsius"),
                        Some((low, high, 0.5)),
                        None,
                        number_of(target),
                    );
                }
                self.characteristic(
                    "36",
                    "uint8",
                    READ_WRITE,
                    None,
                    Some((0., 1., 1.)),
                    Some(vec![0]),
                    Source::Units,
                );
            }
            Kind::Blind => {
                self.service("8C", true);
                self.characteristic(
                    "6D",
                    "uint8",
                    READ,
                    Some("percentage"),
                    percent,
                    None,
                    number_of(&accessory.value),
                );
                if let Some(target) = &accessory.target {
                    self.characteristic(
                        "7C",
                        "uint8",
                        READ_WRITE,
                        Some("percentage"),
                        percent,
                        None,
                        number_of(target),
                    );
                }
                self.characteristic(
                    "72",
                    "uint8",
                    READ,
                    None,
                    Some((0., 2., 1.)),
                    None,
                    Source::Fixed(json!(2)),
                );
            }
        }
    }
}

impl Database {
    /// The database of `config`, with the accessories' numbers `aids` (in its order).
    pub fn new(config: &Config, aids: &[u64], device_id: &str, version: &str) -> Self {
        let mut builder = Builder {
            database: Database {
                accessories: Vec::new(),
                characteristics: Vec::new(),
            },
            aid: 1,
            iid: 0,
        };
        builder.accessory(1);
        builder.information(config.name.trim(), "Procerion bridge", device_id, version);
        builder.service("A2", false);
        builder.fixed("37", "1.1.0");
        for (accessory, aid) in config.accessories.iter().zip(aids) {
            builder.accessory(*aid);
            builder.information(
                accessory.name.trim(),
                accessory.kind.model(),
                &accessory.id,
                version,
            );
            builder.kind(accessory);
        }
        builder.database
    }

    pub fn find(&self, aid: u64, iid: u64) -> Option<&Characteristic> {
        self.characteristics
            .iter()
            .find(|c| c.aid == aid && c.iid == iid)
    }

    /// `/accessories`.
    pub fn json(&self, plc: &dyn Plc) -> Value {
        let accessories: Vec<Value> = self
            .accessories
            .iter()
            .map(|(aid, services)| {
                let services: Vec<Value> = services
                    .iter()
                    .map(|service| {
                        let mut out = json!({
                            "iid": service.iid,
                            "type": service.kind,
                            "characteristics": service
                                .characteristics
                                .iter()
                                .map(|i| self.characteristics[*i].json(plc))
                                .collect::<Vec<_>>(),
                        });
                        if service.primary {
                            out["primary"] = json!(true);
                        }
                        out
                    })
                    .collect();
                json!({ "aid": aid, "services": services })
            })
            .collect();
        json!({ "accessories": accessories })
    }

    /// What identifies the database without its values: the Home app's configuration number
    /// changes with it.
    pub fn shape(&self) -> String {
        let mut text = String::new();
        for (aid, services) in &self.accessories {
            text.push_str(&format!("a{aid}"));
            for service in services {
                text.push_str(&format!("s{}:{}", service.iid, service.kind));
                for i in &service.characteristics {
                    let c = &self.characteristics[*i];
                    text.push_str(&format!(
                        "c{}:{}:{}:{:?}:{:?}",
                        c.iid, c.kind, c.format, c.range, c.valid
                    ));
                    if let Source::Fixed(value) = &c.source {
                        text.push_str(&value.to_string());
                    }
                }
            }
        }
        crate::hex(&crate::crypto::sha512(&[text.as_bytes()])[..16])
    }
}

/// A value as a number; none for TIME and STRING.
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
