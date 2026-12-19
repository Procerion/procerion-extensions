//! The setup of Apple Home, as the setup tool edits it and builds it
//! (`plc_runtime_client::extension_setup`).
//!
//! The project keeps a [`Config`] with the variables as the program names them (a name without
//! a dot is the program instance's own) and may hold accessories that wait for a variable. When
//! the program is built, [`build`] leaves those out, gives the full paths, checks the setup and
//! gives the service's part of `services.json`.
//!
//! Accessories are suggested from the program: a BOOL becomes a switch, a number a sensor whose
//! kind the declaration's comment gives (`Temp : REAL; (* Living room [°C] *)` a temperature
//! sensor, `[%]` a humidity sensor, `[lx]` a light sensor).
use crate::{Accessory, Config, Kind, Point, DEFAULT_PORT, EXTENSION, FORMAT, MAX_ACCESSORIES};
use plc_runtime_client::extension_setup::{ProgramVariables, SetupResult, Variable};
use plc_runtime_client::extensions::ServiceUse;

/// The lowest version of the service whose configuration this setup writes.
pub const SERVICE_VERSION: &str = "0.1.0";

/// What a kind is called in the tool (translate with `tr`).
pub fn kind_text(kind: Kind) -> &'static str {
    match kind {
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

/// The setup of a new bridge for the device `device`: a new setup code and setup id.
pub fn new_setup(device: &str) -> Config {
    let name = device.trim();
    Config {
        format: FORMAT,
        name: if name.is_empty() {
            "Procerion".into()
        } else {
            name.chars().take(64).collect()
        },
        setup_code: crate::new_code(),
        setup_id: crate::new_setup_id(),
        port: DEFAULT_PORT,
        interval_ms: 500,
        forget: 0,
        accessories: Vec::new(),
    }
}

fn filled(point: &Option<Point>) -> bool {
    point.as_ref().is_some_and(|p| !p.path.trim().is_empty())
}

/// Whether an accessory still waits for a variable it needs.
pub fn waits(accessory: &Accessory) -> bool {
    accessory.value.path.trim().is_empty()
        || (matches!(accessory.kind, Kind::Thermostat | Kind::Blind) && !filled(&accessory.target))
}

/// The number of accessories that wait for a variable.
pub fn waiting(setup: &Config) -> usize {
    setup.accessories.iter().filter(|a| waits(a)).count()
}

/// The setup with the full variable paths, without the accessories that wait for a variable.
pub fn with_paths(setup: &Config, variables: &ProgramVariables) -> Config {
    let full = |point: &Point| Point {
        path: variables.full_path(&point.path),
        kind: point.kind.trim().to_ascii_uppercase(),
    };
    let optional = |point: &Option<Point>| {
        point
            .as_ref()
            .filter(|p| !p.path.trim().is_empty())
            .map(full)
    };
    Config {
        name: setup.name.trim().to_owned(),
        setup_code: setup.setup_code.trim().to_owned(),
        setup_id: setup.setup_id.trim().to_owned(),
        accessories: setup
            .accessories
            .iter()
            .filter(|a| !waits(a))
            .map(|a| Accessory {
                name: a.name.trim().to_owned(),
                value: full(&a.value),
                brightness: optional(&a.brightness),
                target: optional(&a.target),
                heating: optional(&a.heating),
                enable: optional(&a.enable),
                ..a.clone()
            })
            .collect(),
        ..setup.clone()
    }
}

/// The service's part of `services.json` from the project's setup, or the problems that stop the
/// build.
pub fn build(setup: &serde_json::Value, variables: &ProgramVariables) -> SetupResult {
    let format = procerion_i18n::format;
    let mut result = SetupResult {
        format: plc_runtime_client::extension_setup::FORMAT,
        setup: setup.clone(),
        ..SetupResult::default()
    };
    if setup.is_null() {
        return result;
    }
    let setup: Config = match serde_json::from_value(setup.clone()) {
        Ok(setup) => setup,
        Err(error) => {
            result.problems.push(format(
                "The Apple Home setup cannot be read: {}",
                &[&error.to_string()],
            ));
            return result;
        }
    };
    let accessories = setup.accessories.len();
    result.summary = format("{} accessories", &[&accessories.to_string()]);
    let waiting = waiting(&setup);
    if waiting > 0 {
        result.notes.push(format(
            "{} accessories have no variable yet: they are not sent to the PLC until they get one.",
            &[&waiting.to_string()],
        ));
    }
    if waiting == accessories {
        return result;
    }
    let config = with_paths(&setup, variables);
    if let Err(error) = config.check() {
        result.problems.push(format("Apple Home: {}", &[&error]));
        return result;
    }
    if variables.built {
        let known = |path: &str| {
            variables
                .variables
                .iter()
                .any(|v| variables.full_path(&v.path).eq_ignore_ascii_case(path))
        };
        for accessory in &config.accessories {
            for (point, _) in accessory.points() {
                if !known(&point.path) {
                    result.problems.push(format(
                        "Apple Home: {} ({}) is not in the program.",
                        &[&point.path, &accessory.name],
                    ));
                }
            }
        }
        if !result.problems.is_empty() {
            return result;
        }
    }
    let (reads, writes) = config.uses();
    result.service = Some(ServiceUse {
        id: EXTENSION.into(),
        version: SERVICE_VERSION.into(),
        config: serde_json::to_value(&config).unwrap_or_default(),
        secrets: Vec::new(),
        reads,
        writes,
    });
    result
}

/// A comment as (name, unit): the unit is the text in brackets.
pub fn name_and_unit(comment: &str) -> (String, String) {
    if let (Some(open), Some(close)) = (comment.rfind('['), comment.rfind(']')) {
        if open < close {
            let unit = comment[open + 1..close].trim().to_owned();
            let name = format!("{} {}", &comment[..open], &comment[close + 1..]);
            return (name.split_whitespace().collect::<Vec<_>>().join(" "), unit);
        }
    }
    (comment.trim().to_owned(), String::new())
}

/// A readable name from a variable's path: `LivingRoomTemp` → `Living Room Temp`.
pub fn spoken(path: &str) -> String {
    let last = path.rsplit('.').next().unwrap_or(path);
    let mut out = String::new();
    let mut previous: Option<char> = None;
    for c in last.chars() {
        if c == '_' {
            out.push(' ');
        } else {
            if c.is_ascii_uppercase() && previous.is_some_and(|p| p.is_ascii_lowercase()) {
                out.push(' ');
            }
            out.push(c);
        }
        previous = Some(c);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// An id made of letters, digits and `_` from `text`.
pub fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.trim().to_lowercase().chars() {
        let c = match c {
            'æ' => "ae".into(),
            'ø' => "o".into(),
            'å' => "a".into(),
            'ä' => "a".into(),
            'ö' => "o".into(),
            'ü' => "u".into(),
            'ß' => "ss".into(),
            c if c.is_ascii_alphanumeric() => c.to_string(),
            _ => "_".into(),
        };
        out.push_str(&c);
    }
    let out: Vec<&str> = out.split('_').filter(|p| !p.is_empty()).collect();
    let out = out.join("_");
    if out.is_empty() {
        "accessory".into()
    } else {
        out.chars().take(48).collect()
    }
}

/// An id not among `taken`, made from `text`.
pub fn free_id(text: &str, taken: &[&str]) -> String {
    let base = slug(text);
    let mut id = base.clone();
    let mut n = 2;
    while taken.contains(&id.as_str()) {
        id = format!("{base}_{n}");
        n += 1;
    }
    id
}

/// Whether a variable of type `kind` can be the main value of an accessory of `accessory`.
pub fn fits(accessory: Kind, kind: &str) -> bool {
    if accessory.on_off() {
        kind == "BOOL"
    } else {
        crate::number(kind)
    }
}

/// The sensor a number's unit or name suggests.
fn sensor_of(unit: &str, name: &str) -> Kind {
    let name = name.to_lowercase();
    match unit {
        "%" | "%RH" | "% RH" => Kind::Humidity,
        "lx" | "lux" => Kind::LightLevel,
        _ if ["humid", "fukt", "feucht", "humidit"]
            .iter()
            .any(|w| name.contains(w)) =>
        {
            Kind::Humidity
        }
        _ if ["lux", "light", "lys", "licht", "lumi"]
            .iter()
            .any(|w| name.contains(w)) =>
        {
            Kind::LightLevel
        }
        _ => Kind::Temperature,
    }
}

/// An accessory for the variable `path` of type `kind`, named from its comment; none when the
/// Home app cannot show the type.
pub fn suggest(path: &str, kind: &str, comment: Option<&str>, taken: &[&str]) -> Option<Accessory> {
    let kind = kind.trim().to_ascii_uppercase();
    let (name, unit) = comment.map(name_and_unit).unwrap_or_default();
    let name = if name.is_empty() { spoken(path) } else { name };
    let name: String = name.chars().take(64).collect();
    let accessory = if kind == "BOOL" {
        Kind::Switch
    } else if crate::number(&kind) {
        sensor_of(&unit, &format!("{name} {path}"))
    } else {
        return None;
    };
    Some(Accessory {
        id: free_id(&name, taken),
        name,
        kind: accessory,
        value: Point {
            path: path.trim().into(),
            kind,
        },
        ..Accessory::default()
    })
}

/// What [`take_offer`] did with a variable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Taken {
    /// A new accessory at this place in the list.
    Added(usize),
    /// The accessory at this place already shows or sets the variable.
    Present(usize),
    /// The Home app cannot show a variable of this type.
    Unshown { path: String, kind: String },
    /// The list has [`MAX_ACCESSORIES`] already.
    Full { path: String },
}

impl Taken {
    pub fn accessory(&self) -> Option<usize> {
        match self {
            Taken::Added(i) | Taken::Present(i) => Some(*i),
            _ => None,
        }
    }
}

/// Takes the variables Studio offered: each becomes an accessory unless one already has it.
pub fn take_offer(setup: &mut Config, offered: &[Variable]) -> Vec<Taken> {
    let mut out = Vec::new();
    for variable in offered {
        let path = variable.path.trim();
        if path.is_empty() {
            continue;
        }
        let kind = variable.kind.trim().to_ascii_uppercase();
        let present = setup.accessories.iter().position(|a| {
            a.points()
                .iter()
                .any(|(p, _)| p.path.trim().eq_ignore_ascii_case(path))
        });
        if let Some(i) = present {
            out.push(Taken::Present(i));
            continue;
        }
        if setup.accessories.len() >= MAX_ACCESSORIES {
            out.push(Taken::Full { path: path.into() });
            continue;
        }
        let taken: Vec<&str> = setup.accessories.iter().map(|a| a.id.as_str()).collect();
        let comment = (!variable.comment.trim().is_empty()).then_some(variable.comment.as_str());
        match suggest(path, &kind, comment, &taken) {
            Some(accessory) => {
                setup.accessories.push(accessory);
                out.push(Taken::Added(setup.accessories.len() - 1));
            }
            None => out.push(Taken::Unshown {
                path: path.into(),
                kind,
            }),
        }
    }
    out
}

/// Changes an accessory's kind: a value that does not fit is emptied, the parts the new kind
/// does not have go.
pub fn set_kind(accessory: &mut Accessory, kind: Kind) {
    accessory.kind = kind;
    if !fits(kind, &accessory.value.kind) {
        accessory.value = Point::default();
    }
    if kind != Kind::Light {
        accessory.brightness = None;
    }
    if !matches!(kind, Kind::Thermostat | Kind::Blind) {
        accessory.target = None;
    } else if accessory.target.is_none() {
        accessory.target = Some(Point::default());
    }
    if kind != Kind::Thermostat {
        accessory.heating = None;
        accessory.enable = None;
        accessory.min = None;
        accessory.max = None;
    }
    if kind != Kind::Contact {
        accessory.invert = false;
    }
}

/// The program's own variables and the global ones that no accessory has and the Home app can
/// show (not the variables Studio declares for alarms, recipes and data sources).
pub fn candidates<'a>(setup: &Config, variables: &'a ProgramVariables) -> Vec<&'a Variable> {
    let used: Vec<String> = setup
        .accessories
        .iter()
        .flat_map(|a| a.points())
        .map(|(p, _)| p.path.to_ascii_uppercase())
        .collect();
    variables
        .variables
        .iter()
        .filter(|v| {
            let upper = v.path.to_ascii_uppercase();
            let kind = v.kind.trim().to_ascii_uppercase();
            (kind == "BOOL" || crate::number(&kind))
                && v.path.matches('.').count() <= 1
                && !used.contains(&upper)
                && ![
                    "DATA_",
                    "MQTT_",
                    "ALARM_",
                    "ALARMS_",
                    "RECIPE_",
                    "PROCERION",
                ]
                .iter()
                .any(|p| upper.starts_with(p) || upper.contains(&format!(".{p}")))
        })
        .collect()
}

/// An accessory for each of [`candidates`].
pub fn suggestions(setup: &Config, variables: &ProgramVariables) -> Vec<Accessory> {
    let mut ids: Vec<String> = setup.accessories.iter().map(|a| a.id.clone()).collect();
    let mut out = Vec::new();
    for variable in candidates(setup, variables) {
        let taken: Vec<&str> = ids.iter().map(String::as_str).collect();
        let comment = (!variable.comment.trim().is_empty()).then_some(variable.comment.as_str());
        if let Some(accessory) = suggest(&variable.path, &variable.kind, comment, &taken) {
            ids.push(accessory.id.clone());
            out.push(accessory);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use plc_runtime_client::extension_setup::ProgramVariables;

    fn variable(path: &str, kind: &str, comment: &str) -> Variable {
        Variable {
            path: path.into(),
            kind: kind.into(),
            comment: comment.into(),
        }
    }

    #[test]
    fn offered_variables_become_accessories_and_the_build_gives_full_paths() {
        let mut setup = new_setup("Hus");
        assert!(crate::valid_code(&setup.setup_code));
        let taken = take_offer(
            &mut setup,
            &[
                variable("Room", "REAL", "Stue [°C]"),
                variable("Humid", "REAL", "Bad [%]"),
                variable("Pump", "BOOL", ""),
                variable("Room", "REAL", ""),
                variable("Text", "STRING[80]", ""),
            ],
        );
        assert_eq!(
            taken[..4],
            [
                Taken::Added(0),
                Taken::Added(1),
                Taken::Added(2),
                Taken::Present(0)
            ]
        );
        assert!(matches!(taken[4], Taken::Unshown { .. }));
        assert_eq!(setup.accessories[0].kind, Kind::Temperature);
        assert_eq!(setup.accessories[0].name, "Stue");
        assert_eq!(setup.accessories[1].kind, Kind::Humidity);
        assert_eq!(setup.accessories[2].kind, Kind::Switch);
        assert_eq!(setup.accessories[2].name, "Pump");
        // A thermostat without its setpoint waits.
        setup.accessories.push(Accessory {
            id: "heat".into(),
            name: "Heat".into(),
            ..Accessory::default()
        });
        set_kind(&mut setup.accessories[3], Kind::Thermostat);
        let variables = ProgramVariables {
            instance: "MainInstance".into(),
            built: true,
            variables: vec![
                variable("Room", "REAL", ""),
                variable("Humid", "REAL", ""),
                variable("Pump", "BOOL", ""),
            ],
            ..ProgramVariables::default()
        };
        let value = serde_json::to_value(&setup).unwrap();
        let result = build(&value, &variables);
        assert!(result.problems.is_empty(), "{:?}", result.problems);
        assert_eq!(result.notes.len(), 1);
        let service = result.service.unwrap();
        assert_eq!(service.writes, ["MainInstance.Pump"]);
        assert_eq!(service.reads, ["MainInstance.Room", "MainInstance.Humid"]);
        let config: Config = serde_json::from_value(service.config).unwrap();
        assert_eq!(config.accessories.len(), 3);
        // A variable the program lacks stops the build.
        let mut lacking = variables.clone();
        lacking.variables.pop();
        let result = build(&value, &lacking);
        assert!(result.service.is_none());
        assert!(result.problems[0].contains("MainInstance.Pump"));
    }
}
