//! The extension's setup as the project keeps it (Studio 0.999.314): the same as the service's
//! [`Config`], with the variable paths as the setup tool shows them (a path without a dot is the
//! program instance's own). [`build`] gives Studio the service's part of `services.json`.
use crate::{ChargePoint, Config, Point, Role, EXTENSION};
use plc_runtime_client::extension_setup::{ProgramVariables, SetupResult};
use plc_runtime_client::extensions::ServiceUse;
use procerion_i18n::tr;
use std::collections::BTreeMap;

/// The lowest version of the service a setup made by this tool needs.
pub const SERVICE_VERSION: &str = "0.2.0";

/// The text of a role in the setup tool.
pub fn role_text(role: Role) -> &'static str {
    match role {
        Role::Limit => tr("Current limit [A]"),
        Role::Start => tr("Start (rising edge)"),
        Role::Stop => tr("Stop (rising edge)"),
        Role::Online => tr("Connected"),
        Role::Status => tr("Status"),
        Role::Plugged => tr("Car plugged in"),
        Role::Charging => tr("Charging"),
        Role::Power => tr("Power [kW]"),
        Role::Energy => tr("Meter [kWh]"),
        Role::Session => tr("Session [kWh]"),
        Role::Current => tr("Current [A]"),
        Role::Voltage => tr("Voltage [V]"),
        Role::Transaction => tr("Transaction"),
        Role::Tag => tr("Id tag"),
        Role::Error => tr("Error code"),
        Role::Accepted => tr("Limit accepted"),
    }
}

/// A new setup with one charger.
pub fn new_setup() -> Config {
    Config {
        charge_points: vec![new_charge_point(&[])],
        ..Config::default()
    }
}

/// A new charger whose id and variable names are not taken.
pub fn new_charge_point(taken: &[&ChargePoint]) -> ChargePoint {
    let mut n = taken.len() + 1;
    let free = |n: usize| {
        let id = format!("CP{n}");
        !taken.iter().any(|p| p.id.eq_ignore_ascii_case(&id))
    };
    while !free(n) {
        n += 1;
    }
    let mut point = ChargePoint {
        id: format!("CP{n}"),
        name: format!("{} {n}", tr("Charger")),
        connector: 1,
        ..ChargePoint::default()
    };
    point.points = standard_points(&format!("Ev{n}"));
    point
}

/// The variables of a charger by their standard names: `<prefix>_LimitA`, `<prefix>_Status` …
pub fn standard_points(prefix: &str) -> BTreeMap<Role, Point> {
    Role::ALL
        .into_iter()
        .map(|role| {
            let (name, kind) = role.standard();
            (
                role,
                Point {
                    path: format!("{prefix}_{name}"),
                    kind: kind.into(),
                },
            )
        })
        .collect()
}

/// ST declarations of a charger's variables (paths without a dot), to put in the program.
pub fn declarations(charge_point: &ChargePoint) -> String {
    let mut out = format!(
        "(* OCPP: {} ({}) *)\n",
        charge_point.name.trim(),
        charge_point.id
    );
    for (role, point) in &charge_point.points {
        let path = point.path.trim();
        if path.is_empty() || path.contains('.') {
            continue;
        }
        let kind = point.kind.trim().to_ascii_uppercase();
        let start = if *role == Role::Limit { " := 16.0" } else { "" };
        out.push_str(&format!(
            "{path} : {kind}{start}; (* {} *)\n",
            role_text(*role)
        ));
    }
    out
}

/// The setup with the full variable paths and without unfilled variables.
pub fn with_paths(setup: &Config, variables: &ProgramVariables) -> Config {
    Config {
        password_secret: setup.password_secret.trim().to_owned(),
        id_tags: setup
            .id_tags
            .iter()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty())
            .collect(),
        charge_points: setup
            .charge_points
            .iter()
            .map(|p| ChargePoint {
                id: p.id.trim().to_owned(),
                name: p.name.trim().to_owned(),
                id_tag: p.id_tag.trim().to_owned(),
                points: p
                    .points
                    .iter()
                    .filter(|(_, point)| !point.path.trim().is_empty())
                    .map(|(role, point)| {
                        (
                            *role,
                            Point {
                                path: variables.full_path(&point.path),
                                kind: point.kind.trim().to_ascii_uppercase(),
                            },
                        )
                    })
                    .collect(),
                ..p.clone()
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
                "The OCPP setup cannot be read: {}",
                &[&error.to_string()],
            ));
            return result;
        }
    };
    result.summary = format("{} chargers", &[&setup.charge_points.len().to_string()]);
    let config = with_paths(&setup, variables);
    if let Err(error) = config.check() {
        result.problems.push(format("OCPP: {}", &[&error]));
        return result;
    }
    if variables.built {
        let known = |path: &str| {
            variables
                .variables
                .iter()
                .any(|v| variables.full_path(&v.path).eq_ignore_ascii_case(path))
        };
        for charge_point in &config.charge_points {
            for point in charge_point.points.values() {
                if !known(&point.path) {
                    result.problems.push(format(
                        "OCPP: {} ({}) is not in the program.",
                        &[&point.path, &charge_point.name],
                    ));
                }
            }
        }
        if !result.problems.is_empty() {
            return result;
        }
    }
    if config.password_secret.is_empty() {
        result.notes.push(
            tr("The chargers connect without a password: anyone on the network who knows a charger's id can act as it.")
                .to_owned(),
        );
    }
    let (reads, writes) = config.uses();
    result.service = Some(ServiceUse {
        id: EXTENSION.into(),
        version: SERVICE_VERSION.into(),
        secrets: if config.password_secret.is_empty() {
            Vec::new()
        } else {
            vec![config.password_secret.clone()]
        },
        config: serde_json::to_value(&config).unwrap_or_default(),
        reads,
        writes,
    });
    result
}
