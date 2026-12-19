//! The setup of Home Assistant, as the setup tool edits it and builds it
//! (`plc_runtime_client::extension_setup`).
//!
//! The project keeps a [`Config`] with the variables as the program names them (a name without
//! a dot is the program instance's own) and may hold entities that wait for a variable. When the
//! program is built, [`build`] leaves those out, gives the full paths, checks the setup and gives
//! the service's part of `services.json`.
//!
//! Entities are suggested from the program: the type gives the kind (BOOL a binary sensor, a
//! number or a STRING a sensor) and the declaration's comment the name and the unit, written as
//! `Temp : REAL; (* Living room temperature [°C] *)`; the unit gives the device class.
use crate::entities::{
    Component, Device, Entity, HomeAssistant, Point, SelectOption, DEFAULT_PREFIX, MAX_ENTITIES,
};
use crate::{Broker, Config, EXTENSION, FORMAT};
use plc_runtime_client::extension_setup::{ProgramVariables, SetupResult, Variable};
use plc_runtime_client::extensions::ServiceUse;

/// The broker of a new setup: the Mosquitto add-on on Home Assistant's own name.
pub const DEFAULT_BROKER: &str = "mqtt://homeassistant.local:1883";

/// The lowest version of the service whose configuration this setup writes.
pub const SERVICE_VERSION: &str = "0.1.0";

pub const COMPONENTS: [Component; 7] = [
    Component::Sensor,
    Component::BinarySensor,
    Component::Switch,
    Component::Number,
    Component::Select,
    Component::Button,
    Component::Climate,
];

/// What a component is called in the tool (translate with `tr`).
pub fn component_text(component: Component) -> &'static str {
    match component {
        Component::Sensor => "Sensor",
        Component::BinarySensor => "Binary sensor",
        Component::Switch => "Switch",
        Component::Number => "Number",
        Component::Select => "Select",
        Component::Button => "Button",
        Component::Climate => "Thermostat",
    }
}

/// The device classes Home Assistant knows for a component (the common ones).
pub fn device_classes(component: Component) -> &'static [&'static str] {
    match component {
        Component::Sensor => &[
            "",
            "temperature",
            "humidity",
            "power",
            "energy",
            "voltage",
            "current",
            "frequency",
            "pressure",
            "illuminance",
            "carbon_dioxide",
            "monetary",
            "duration",
        ],
        Component::BinarySensor => &[
            "",
            "door",
            "window",
            "opening",
            "motion",
            "occupancy",
            "moisture",
            "smoke",
            "heat",
            "running",
            "problem",
            "power",
        ],
        Component::Switch => &["", "switch", "outlet"],
        Component::Number => &["", "temperature", "humidity", "power", "voltage", "current"],
        Component::Button => &["", "restart", "update", "identify"],
        Component::Select | Component::Climate => &[""],
    }
}

/// Letters and digits with æøå written out, others as one `_`.
fn identifier(name: &str) -> String {
    let mut text = String::new();
    for c in name.trim().chars() {
        match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' => text.push(c),
            'æ' => text.push_str("ae"),
            'Æ' => text.push_str("Ae"),
            'ø' | 'ö' => text.push('o'),
            'Ø' | 'Ö' => text.push('O'),
            'å' | 'ä' => text.push('a'),
            'Å' | 'Ä' => text.push('A'),
            'ü' => text.push('u'),
            'Ü' => text.push('U'),
            _ => {
                if !text.is_empty() && !text.ends_with('_') {
                    text.push('_');
                }
            }
        }
    }
    let text: String = text.trim_end_matches('_').chars().take(40).collect();
    text.trim_end_matches('_').to_owned()
}

/// Lower-case letters, digits and `_` (æøå written out), for ids and node ids.
pub fn slug(text: &str) -> String {
    let id = identifier(text).to_ascii_lowercase();
    let mut out: String = id.trim_matches('_').chars().take(64).collect();
    if out.is_empty() {
        out = "plc".into();
    }
    out
}

/// A new Home Assistant part for the PLC `device`.
pub fn new_home(device: &str) -> HomeAssistant {
    let node = slug(device).replace('_', "-");
    HomeAssistant {
        prefix: DEFAULT_PREFIX.into(),
        base: format!("procerion/{node}"),
        node_id: node,
        min_interval_ms: 500,
        device: Device {
            name: if device.trim().is_empty() {
                "PLC".into()
            } else {
                device.trim().into()
            },
            model: String::new(),
            suggested_area: String::new(),
        },
        entities: Vec::new(),
    }
}

/// A new setup for the PLC `device`: Home Assistant's own broker, status under the base.
pub fn new_setup(device: &str) -> Config {
    let home = new_home(device);
    Config {
        format: FORMAT,
        broker: Broker {
            url: DEFAULT_BROKER.into(),
            client_id: String::new(),
            username: String::new(),
            password_secret: None,
            keepalive_s: 60,
            timeout_ms: 10_000,
            max_bytes: 256 * 1024,
            ca_pem: String::new(),
            status_topic: format!("{}/status", home.base),
        },
        home_assistant: home,
    }
}

/// The setup with the full variable paths, without the entities that wait for a variable.
pub fn with_paths(setup: &HomeAssistant, variables: &ProgramVariables) -> HomeAssistant {
    let full = |path: &str| variables.full_path(path);
    let point = |point: &Option<Point>| {
        point
            .as_ref()
            .filter(|p| !p.path.trim().is_empty())
            .map(|p| Point {
                path: full(&p.path),
                kind: p.kind.clone(),
            })
    };
    HomeAssistant {
        entities: setup
            .entities
            .iter()
            .filter(|entity| !entity.path.trim().is_empty())
            .map(|entity| Entity {
                path: full(&entity.path),
                target: point(&entity.target),
                heating: point(&entity.heating),
                enable: point(&entity.enable),
                name: entity.name.trim().to_owned(),
                unit: entity.unit.trim().to_owned(),
                ..entity.clone()
            })
            .collect(),
        prefix: setup.prefix.trim().to_owned(),
        base: setup.base.trim().to_owned(),
        node_id: setup.node_id.trim().to_owned(),
        ..setup.clone()
    }
}

/// The number of entities that wait for a variable.
pub fn waiting(setup: &Config) -> usize {
    setup
        .home_assistant
        .entities
        .iter()
        .filter(|e| e.path.trim().is_empty())
        .count()
}

/// The result of a setup for the build: the service with full paths, or why not.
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
                "Home Assistant's setup cannot be read: {}",
                &[&error.to_string()],
            ));
            return result;
        }
    };
    let entities = setup.home_assistant.entities.len();
    result.summary = format("{} entities", &[&entities.to_string()]);
    let waiting = waiting(&setup);
    if waiting > 0 {
        result.notes.push(format(
            "{} entities have no variable yet: they are not sent to the PLC until they get one.",
            &[&waiting.to_string()],
        ));
    }
    if waiting == entities {
        return result;
    }
    let mut config = Config {
        home_assistant: with_paths(&setup.home_assistant, variables),
        ..setup
    };
    config.broker.url = config.broker.url.trim().to_owned();
    config.broker.status_topic = config.broker.status_topic.trim().to_owned();
    if config.broker.status_topic.is_empty() {
        config.broker.status_topic = format!("{}/status", config.home_assistant.base);
    }
    if config
        .broker
        .password_secret
        .as_deref()
        .is_some_and(|s| s.trim().is_empty())
    {
        config.broker.password_secret = None;
    }
    if let Err(error) = config.check() {
        result
            .problems
            .push(format("Home Assistant: {}", &[&error]));
        return result;
    }
    if variables.built {
        let known = |path: &str| {
            variables
                .variables
                .iter()
                .any(|v| variables.full_path(&v.path).eq_ignore_ascii_case(path))
        };
        for entity in &config.home_assistant.entities {
            for (point, _) in entity.points() {
                if !known(&point.path) {
                    result.problems.push(format(
                        "Home Assistant: {} ({}) is not in the program.",
                        &[&point.path, &entity.name],
                    ));
                }
            }
        }
        if !result.problems.is_empty() {
            return result;
        }
    }
    let (reads, writes) = config.uses();
    let secrets = config.secrets();
    result.service = Some(ServiceUse {
        id: EXTENSION.into(),
        version: SERVICE_VERSION.into(),
        config: serde_json::to_value(&config).unwrap_or_default(),
        secrets,
        reads,
        writes,
    });
    if result.summary.is_empty() {
        result.summary = "Home Assistant".into();
    }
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

/// The device and state class a unit suggests.
pub fn classes_of(unit: &str) -> (&'static str, &'static str) {
    match unit {
        "°C" | "°F" | "K" | "C" => ("temperature", "measurement"),
        "W" | "kW" => ("power", "measurement"),
        "Wh" | "kWh" | "MWh" => ("energy", "total_increasing"),
        "V" => ("voltage", "measurement"),
        "A" | "mA" => ("current", "measurement"),
        "Hz" => ("frequency", "measurement"),
        "hPa" | "Pa" | "bar" | "mbar" => ("pressure", "measurement"),
        "lx" => ("illuminance", "measurement"),
        "ppm" => ("carbon_dioxide", "measurement"),
        "%RH" | "% RH" => ("humidity", "measurement"),
        _ => ("", "measurement"),
    }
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

/// Whether a type can be shown at all.
pub fn shown(kind: &str) -> bool {
    kind == "BOOL" || number(kind) || plc_runtime_client::datasources::is_string_type(kind)
}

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

/// Whether a variable of type `kind` fits an entity of `component`.
pub fn fits(component: Component, kind: &str) -> bool {
    match component {
        Component::BinarySensor | Component::Switch | Component::Button => kind == "BOOL",
        Component::Sensor => shown(kind) && kind != "BOOL",
        Component::Select => number(kind) && !matches!(kind, "REAL" | "LREAL"),
        Component::Number | Component::Climate => number(kind),
    }
}

/// The entity suggested for a variable, or none when its type cannot be shown.
pub fn suggest(path: &str, kind: &str, comment: Option<&str>, taken: &[&str]) -> Option<Entity> {
    if !shown(kind) {
        return None;
    }
    let (name, unit) = comment.map(name_and_unit).unwrap_or_default();
    let name = if name.is_empty() { spoken(path) } else { name };
    let component = if kind == "BOOL" {
        Component::BinarySensor
    } else {
        Component::Sensor
    };
    let (device_class, state_class) = if component == Component::Sensor && number(kind) {
        classes_of(&unit)
    } else {
        ("", "")
    };
    Some(Entity {
        id: free_id(path.rsplit('.').next().unwrap_or(path), taken),
        name,
        component,
        path: path.to_owned(),
        kind: kind.to_owned(),
        unit,
        device_class: device_class.into(),
        state_class: state_class.into(),
        icon: String::new(),
        min: None,
        max: None,
        step: None,
        target: None,
        heating: None,
        enable: None,
        options: Vec::new(),
    })
}

/// The variables «Add all» takes: the program's own and the global lists' (not members of
/// function blocks), of a type Home Assistant can show, not yet in the setup, and not made by
/// Studio (data sources, alarms, recipes).
pub fn candidates<'a>(
    setup: &HomeAssistant,
    variables: &'a ProgramVariables,
) -> Vec<&'a plc_runtime_client::extension_setup::Variable> {
    let used: Vec<String> = setup
        .entities
        .iter()
        .flat_map(|e| e.points())
        .map(|(p, _)| p.path.to_ascii_uppercase())
        .collect();
    variables
        .variables
        .iter()
        .filter(|v| {
            let upper = v.path.to_ascii_uppercase();
            shown(&v.kind)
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

/// The suggestions «From the program» offers: one entity per candidate, with ids not taken.
pub fn suggestions(setup: &HomeAssistant, variables: &ProgramVariables) -> Vec<Entity> {
    let mut ids: Vec<String> = setup.entities.iter().map(|e| e.id.clone()).collect();
    let mut out = Vec::new();
    for variable in candidates(setup, variables) {
        let taken: Vec<&str> = ids.iter().map(String::as_str).collect();
        let comment = (!variable.comment.trim().is_empty()).then_some(variable.comment.as_str());
        if let Some(entity) = suggest(&variable.path, &variable.kind, comment, &taken) {
            ids.push(entity.id.clone());
            out.push(entity);
        }
    }
    out
}

/// What became of a variable Studio offered («Show in Home Assistant»).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Taken {
    /// A new entity at this place in the list.
    Added(usize),
    /// The entity at this place already shows or sets the variable.
    Present(usize),
    /// Home Assistant cannot show a variable of this type.
    Unshown { path: String, kind: String },
    /// The list has [`MAX_ENTITIES`] already.
    Full { path: String },
}

impl Taken {
    /// The entity the window should show.
    pub fn entity(&self) -> Option<usize> {
        match self {
            Taken::Added(i) | Taken::Present(i) => Some(*i),
            _ => None,
        }
    }
}

/// Takes the variables Studio offered: one that an entity already has (its own value, or a
/// thermostat's setpoint, heating or on/off) shows that entity, one of a type Home Assistant
/// can show becomes a new entity named from its comment, as «From the program» would make it.
pub fn take_offer(setup: &mut HomeAssistant, offered: &[Variable]) -> Vec<Taken> {
    let mut out = Vec::new();
    for variable in offered {
        let path = variable.path.trim();
        if path.is_empty() {
            continue;
        }
        let kind = variable.kind.trim().to_ascii_uppercase();
        let present = setup.entities.iter().position(|e| {
            e.points()
                .iter()
                .any(|(p, _)| p.path.trim().eq_ignore_ascii_case(path))
        });
        if let Some(i) = present {
            out.push(Taken::Present(i));
            continue;
        }
        if setup.entities.len() >= MAX_ENTITIES {
            out.push(Taken::Full { path: path.into() });
            continue;
        }
        let taken: Vec<&str> = setup.entities.iter().map(|e| e.id.as_str()).collect();
        let comment = (!variable.comment.trim().is_empty()).then_some(variable.comment.as_str());
        match suggest(path, &kind, comment, &taken) {
            Some(entity) => {
                setup.entities.push(entity);
                out.push(Taken::Added(setup.entities.len() - 1));
            }
            None => out.push(Taken::Unshown {
                path: path.into(),
                kind,
            }),
        }
    }
    out
}

/// Changes an entity's kind and gives it what the new kind needs.
pub fn set_component(entity: &mut Entity, component: Component) {
    if entity.component == component {
        return;
    }
    entity.component = component;
    if !device_classes(component).contains(&entity.device_class.as_str()) {
        entity.device_class.clear();
    }
    if component != Component::Sensor {
        entity.state_class.clear();
    }
    if !matches!(component, Component::Number | Component::Climate) {
        entity.min = None;
        entity.max = None;
        entity.step = None;
    } else if entity.min.is_none() || entity.max.is_none() {
        let (min, max, step) = if component == Component::Climate {
            (5.0, 30.0, 0.5)
        } else {
            (0.0, 100.0, 1.0)
        };
        entity.min = Some(min);
        entity.max = Some(max);
        entity.step = Some(step);
    }
    if component == Component::Climate {
        entity.target.get_or_insert_with(|| Point {
            path: String::new(),
            kind: "REAL".into(),
        });
        if entity.unit.is_empty() {
            entity.unit = "°C".into();
        }
    } else {
        entity.target = None;
        entity.heating = None;
        entity.enable = None;
    }
    if component == Component::Select {
        if entity.options.is_empty() {
            entity.options = vec![
                SelectOption {
                    value: 0,
                    label: "Off".into(),
                },
                SelectOption {
                    value: 1,
                    label: "On".into(),
                },
            ];
        }
    } else {
        entity.options.clear();
    }
}

/// The choices as `0=Away; 1=Home`.
pub fn options_text(options: &[SelectOption]) -> String {
    options
        .iter()
        .map(|o| format!("{}={}", o.value, o.label))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Choices from `0=Away; 1=Home`; a part without `=` gets the next number.
pub fn parse_options(text: &str) -> Vec<SelectOption> {
    let mut next = 0i64;
    text.split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (value, label) = match part.split_once('=') {
                Some((v, l)) if v.trim().parse::<i64>().is_ok() => {
                    (v.trim().parse::<i64>().unwrap_or(next), l.trim())
                }
                _ => (next, part),
            };
            next = value + 1;
            SelectOption {
                value,
                label: label.to_owned(),
            }
        })
        .collect()
}

/// A unit Home Assistant takes for the class: the same unit written as it wants it (`C` → `°C`,
/// `kwh` → `kWh`), else the first of the class.
pub fn fit_unit(unit: &mut String, units: &[&str]) {
    if units.contains(&unit.as_str()) {
        return;
    }
    let plain = |text: &str| text.trim().trim_start_matches('°').to_ascii_lowercase();
    let wanted = plain(unit);
    *unit = units
        .iter()
        .find(|u| plain(u) == wanted)
        .unwrap_or(&units[0])
        .to_string();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_offered_variable_becomes_an_entity_or_shows_the_one_that_has_it() {
        let mut home = new_home("Hus");
        let offer = |path: &str, kind: &str, comment: &str| Variable {
            path: path.into(),
            kind: kind.into(),
            comment: comment.into(),
        };
        let taken = take_offer(
            &mut home,
            &[
                offer("Temp", "REAL", "Stue [°C]"),
                offer("Pid", "FB_PI", ""),
                offer("GVL.Door", "bool", ""),
            ],
        );
        assert_eq!(
            taken,
            [
                Taken::Added(0),
                Taken::Unshown {
                    path: "Pid".into(),
                    kind: "FB_PI".into()
                },
                Taken::Added(1),
            ]
        );
        assert_eq!(home.entities[0].name, "Stue");
        assert_eq!(home.entities[0].device_class, "temperature");
        assert_eq!(home.entities[1].component, Component::BinarySensor);
        // Again: the entity is there, also when the variable is a thermostat's setpoint.
        home.entities[0].target = Some(Point {
            path: "Setpoint".into(),
            kind: "REAL".into(),
        });
        let again = take_offer(
            &mut home,
            &[offer("temp", "REAL", ""), offer("SETPOINT", "REAL", "")],
        );
        assert_eq!(again, [Taken::Present(0), Taken::Present(0)]);
        assert_eq!(home.entities.len(), 2);
    }

    fn variables(list: &[(&str, &str, &str)], built: bool) -> ProgramVariables {
        ProgramVariables {
            format: 1,
            instance: "MainInstance".into(),
            built,
            variables: list
                .iter()
                .map(|(p, k, c)| Variable {
                    path: p.to_string(),
                    kind: k.to_string(),
                    comment: c.to_string(),
                })
                .collect(),
        }
    }

    #[test]
    fn a_comment_names_the_entity_and_its_unit_gives_the_class() {
        let living = suggest("LivingTemp", "REAL", Some("Stue temperatur [°C]"), &[]).unwrap();
        assert_eq!(
            (living.name.as_str(), living.unit.as_str()),
            ("Stue temperatur", "°C")
        );
        assert_eq!(
            (living.device_class.as_str(), living.state_class.as_str()),
            ("temperature", "measurement")
        );
        assert_eq!(living.component, Component::Sensor);
        assert_eq!(living.id, "livingtemp");
        let meter = suggest("GVL.Meter", "LREAL", Some("Måler [kWh]"), &[]).unwrap();
        assert_eq!(
            (meter.device_class.as_str(), meter.state_class.as_str()),
            ("energy", "total_increasing")
        );
        let door = suggest("Door", "BOOL", None, &["door"]).unwrap();
        assert_eq!(
            (door.component, door.name.as_str(), door.id.as_str()),
            (Component::BinarySensor, "Door", "door_2")
        );
        assert!(suggest("Wait", "TIME", None, &[]).is_none());
        assert_eq!(spoken("Main.FloorHeat_On"), "Floor Heat On");
    }

    #[test]
    fn add_all_takes_the_programs_own_and_global_variables_once() {
        let list = variables(
            &[
                ("Temp", "REAL", "Stue [°C]"),
                ("GVL.Light", "BOOL", ""),
                ("Pid.Integral", "REAL", ""),
                ("Pid.Inner.X", "REAL", ""),
                ("Mqtt_Home_Status", "INT", ""),
                ("Alarm_High_Active", "BOOL", ""),
                ("Delay", "TIME", ""),
            ],
            true,
        );
        let mut setup = new_setup("Hus PLS");
        assert_eq!(
            (
                setup.home_assistant.node_id.as_str(),
                setup.broker.status_topic.as_str()
            ),
            ("hus-pls", "procerion/hus-pls/status")
        );
        let found: Vec<&str> = candidates(&setup.home_assistant, &list)
            .iter()
            .map(|v| v.path.as_str())
            .collect();
        assert_eq!(found, ["Temp", "GVL.Light", "Pid.Integral"]);
        let offered = suggestions(&setup.home_assistant, &list);
        assert_eq!(offered[0].name, "Stue");
        assert_eq!(offered[0].unit, "°C");
        setup.home_assistant.entities.push(offered[0].clone());
        let found: Vec<&str> = candidates(&setup.home_assistant, &list)
            .iter()
            .map(|v| v.path.as_str())
            .collect();
        assert_eq!(found, ["GVL.Light", "Pid.Integral"]);
    }

    #[test]
    fn the_build_gives_full_paths_leaves_waiting_entities_out_and_checks_the_program() {
        let mut setup = new_setup("House");
        setup.broker.password_secret = Some("ha_password".into());
        let mut room = suggest("LivingTemp", "REAL", None, &[]).unwrap();
        set_component(&mut room, Component::Climate);
        assert_eq!(
            (room.min, room.max, room.step),
            (Some(5.0), Some(30.0), Some(0.5))
        );
        room.target = Some(Point {
            path: "LivingSet".into(),
            kind: "REAL".into(),
        });
        room.enable = Some(Point {
            path: "GVL.LivingOn".into(),
            kind: "BOOL".into(),
        });
        setup.home_assistant.entities.push(room);
        let mut scene = suggest("Scene", "INT", None, &["livingtemp"]).unwrap();
        set_component(&mut scene, Component::Select);
        scene.options = parse_options("Away; 5=Home; Night");
        assert_eq!(options_text(&scene.options), "0=Away; 5=Home; 6=Night");
        setup.home_assistant.entities.push(scene);
        let mut waits = suggest("x", "REAL", None, &[]).unwrap();
        waits.path.clear();
        setup.home_assistant.entities.push(waits);
        let value = serde_json::to_value(&setup).unwrap();
        let program = variables(
            &[
                ("LivingTemp", "REAL", ""),
                ("LivingSet", "REAL", ""),
                ("GVL.LivingOn", "BOOL", ""),
                ("Scene", "INT", ""),
            ],
            true,
        );
        let result = build(&value, &program);
        assert!(result.problems.is_empty(), "{:?}", result.problems);
        assert_eq!(result.notes.len(), 1);
        assert_eq!(result.setup, value);
        let service = result.service.unwrap();
        assert_eq!(service.id, EXTENSION);
        assert_eq!(service.secrets, ["ha_password"]);
        assert!(service
            .reads
            .contains(&"MainInstance.LivingTemp".to_string()));
        assert!(service
            .writes
            .contains(&"MainInstance.LivingSet".to_string()));
        assert!(service.writes.contains(&"GVL.LivingOn".to_string()));
        assert!(service.writes.contains(&"MainInstance.Scene".to_string()));
        let config: Config = serde_json::from_value(service.config).unwrap();
        assert_eq!(config.home_assistant.entities.len(), 2);
        config.check().unwrap();
        // A variable the built program does not have stops the build.
        let missing = variables(&[("LivingTemp", "REAL", "")], true);
        assert!(build(&value, &missing).problems[0].contains("MainInstance.LivingSet"));
        // Before a build the variables are not checked.
        assert!(build(
            &value,
            &ProgramVariables {
                built: false,
                ..missing
            }
        )
        .problems
        .is_empty());
        // Back to a sensor: the thermostat's parts go.
        let mut room = setup.home_assistant.entities[0].clone();
        set_component(&mut room, Component::Sensor);
        assert!(room.target.is_none() && room.min.is_none());
        // No setup, or only waiting entities: nothing to run, nothing stops the build.
        assert!(build(&serde_json::Value::Null, &program).service.is_none());
        let fresh = serde_json::to_value(new_setup("House")).unwrap();
        let empty = build(&fresh, &program);
        assert!(empty.service.is_none() && empty.problems.is_empty());
    }

    #[test]
    fn a_unit_is_one_home_assistant_takes_for_the_class() {
        let units = crate::entities::units_of("temperature").unwrap();
        for (typed, fitted) in [("C", "°C"), ("°F", "°F"), ("k", "K"), ("grader", "°C")] {
            let mut unit = typed.to_owned();
            fit_unit(&mut unit, units);
            assert_eq!(unit, fitted);
        }
        let mut unit = "kwh".to_owned();
        fit_unit(&mut unit, crate::entities::units_of("energy").unwrap());
        assert_eq!(unit, "kWh");
        // The check says the same: a temperature in «C» is never made in Home Assistant.
        let mut setup = new_setup("Hus");
        let mut entity = suggest("Temp", "REAL", Some("Kjeller [C]"), &[]).unwrap();
        entity.device_class = "temperature".into();
        setup.home_assistant.entities.push(entity);
        let program = variables(&[("Temp", "REAL", "")], true);
        let result = build(&serde_json::to_value(&setup).unwrap(), &program);
        assert!(result.problems[0].contains("°C"), "{:?}", result.problems);
    }
}
